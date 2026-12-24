use crate::*;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::Command;
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Repository,
    Worktree,
    Submodule,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Repository => "Repository",
            Self::Worktree => "Worktree",
            Self::Submodule => "Submodule",
        }
    }
}

fn roots(preferences: &Value) -> Vec<PathBuf> {
    let delimiter = if cfg!(windows) { ';' } else { ':' };
    text(preferences, "repoScanPath")
        .split(delimiter)
        .filter_map(|p| {
            let p = p.trim();
            if p.is_empty() {
                return None;
            }
            let path = if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
                dirs_home()?.join(rest)
            } else {
                PathBuf::from(p)
            };
            path.is_absolute().then_some(path)
        })
        .filter_map(|path| fs::canonicalize(path).ok())
        .filter(|path| path.is_dir())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn plain(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    true
}

fn kind(path: &Path) -> Option<Kind> {
    let marker = path.join(".git");
    let info = fs::symlink_metadata(&marker).ok()?;
    if !plain(&info) {
        return None;
    }
    if info.is_dir() && marker.join("HEAD").is_file() {
        return Some(Kind::Repository);
    }
    if !info.is_file() || info.len() > 4096 {
        return None;
    }
    let contents = fs::read_to_string(marker).ok()?;
    let target = contents.trim().strip_prefix("gitdir: ")?;
    let folder = path.join(target);
    if !folder.join("HEAD").is_file() {
        return None;
    }
    if folder.join("commondir").is_file() {
        Some(Kind::Worktree)
    } else {
        Some(Kind::Submodule)
    }
}

fn scan(
    roots: Vec<PathBuf>,
    depth: usize,
    include_submodules: bool,
) -> (BTreeMap<PathBuf, Kind>, bool) {
    let mut repos = BTreeMap::new();
    // Overlapping scan roots can reach the same folder with different depth budgets.
    let mut seen = HashSet::new();
    let mut stack: Vec<_> = roots.into_iter().map(|path| (path, depth)).collect();
    let mut budget = 25_000;
    while let Some((path, remaining)) = stack.pop() {
        if !seen.insert((path.clone(), remaining)) {
            continue;
        }
        if budget == 0 || repos.len() == 500 {
            return (repos, true);
        }
        budget -= 1;
        if let Some(found) = kind(&path) {
            if found != Kind::Submodule || include_submodules {
                repos.insert(path.clone(), found);
            }
        }
        if remaining == 0 {
            continue;
        }
        if let Ok(children) = fs::read_dir(path) {
            stack.extend(children.flatten().filter_map(|entry| {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    return None;
                }
                let info = fs::symlink_metadata(entry.path()).ok()?;
                (info.is_dir() && plain(&info)).then(|| (entry.path(), remaining - 1))
            }));
        }
    }
    (repos, false)
}

fn branch(path: &Path) -> String {
    let marker = path.join(".git");
    let head = if marker.is_dir() {
        marker.join("HEAD")
    } else {
        let Ok(data) = fs::read_to_string(marker) else {
            return String::new();
        };
        let Some(target) = data.trim().strip_prefix("gitdir: ") else {
            return String::new();
        };
        path.join(target).join("HEAD")
    };
    if !fs::metadata(&head).is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 4096) {
        return String::new();
    }
    let data = fs::read_to_string(head).unwrap_or_default();
    let name = data.trim().trim_start_matches("ref: refs/heads/");
    name.chars().filter(|c| !c.is_control()).take(100).collect()
}

// Windows canonicalize returns an extended-length path. ShellExecute expects a normal DOS/UNC path.
fn display(path: &Path) -> String {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
}

async fn git(path: &Path, args: &[&str]) -> Result<String, String> {
    let mut git = Command::new("git");
    git.current_dir(path)
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = git
        .output()
        .await
        .map_err(|_| "Git must be installed and available on PATH")?;
    if !output.status.success() {
        return Err(format!("Git {} failed", args[0]));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn check_remove(path: &Path) -> Result<(), String> {
    if kind(path) != Some(Kind::Repository) {
        return Err("Only stand-alone Git repositories can be moved to the Trash".into());
    }
    let top = git(path, &["rev-parse", "--show-toplevel"]).await?;
    if Path::new(top.trim_end()).canonicalize().ok() != path.canonicalize().ok() {
        return Err("Git reports a different working directory".into());
    }
    if !git(
        path,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )
    .await?
    .is_empty()
    {
        return Err("Repository has uncommitted changes or untracked files".into());
    }
    let worktrees = git(path, &["worktree", "list", "--porcelain"]).await?;
    if worktrees
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
        != 1
    {
        return Err("Remove linked worktrees before removing this repository".into());
    }
    let commits = git(
        path,
        &[
            "rev-list",
            "--all",
            "--reflog",
            "--max-count=1",
            "--not",
            "--remotes",
        ],
    )
    .await?;
    if !commits.is_empty() {
        return Err("Local history is absent from the remote-tracking refs".into());
    }
    Ok(())
}

fn clone_form(state: &mut Value, directories: &[PathBuf]) -> Value {
    let mut fields = vec![field(
        "Form.TextField",
        "url",
        "HTTPS repository URL",
        "",
        true,
    )];
    let view = View::default();
    if let Some(default) = directories.first() {
        let items = directories
            .iter()
            .map(|root| {
                let path = display(root);
                node(
                    "Form.Dropdown.Item",
                    json!({"title":path,"value":path}),
                    vec![],
                )
            })
            .collect();
        fields.push(node("Form.Dropdown",
            json!({"id":"directory","title":"Clone Into","defaultValue":display(default),"required":true}), items));
        return view.form(state, "Clone Repo", "Clone Repository", "clone", fields);
    }
    view.finish(
        state,
        "Clone Repo",
        list(
            "",
            "",
            vec![],
            "Configure an existing scan directory in Preferences",
        ),
    )
}

fn configured_apps(preferences: &Value) -> Vec<(String, String)> {
    (1..=5)
        .filter_map(|i| {
            let key = format!("openWith{i}");
            let path = text(preferences, &key);
            let path_ref = Path::new(path);
            let label = path_ref.file_stem()?.to_str()?;
            path_ref
                .is_absolute()
                .then(|| (label.to_owned(), path.to_owned()))
        })
        .collect()
}

fn render(state: &mut Value, remove: bool) -> Result<Value, String> {
    let query = text(state, "query");
    let needle = query.trim().to_lowercase();
    let by_path = text(&state["preferences"], "searchKeys") == "fullPath";
    let apps = configured_apps(&state["preferences"]);
    let mut view = View::default();
    let mut rows = Vec::new();
    for (index, repo) in state["repos"]
        .as_array()
        .ok_or("Run the command again to scan repositories")?
        .iter()
        .enumerate()
    {
        let mut actions = vec![];
        let path = text(repo, "path");
        let name = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        let key = if by_path { path } else { name };
        if !key.to_lowercase().contains(&needle) || (remove && repo["kind"] != "Repository") {
            continue;
        }
        if remove {
            actions.push(view.button("Move to Trash", "remove", json!(path)));
        } else {
            for (label, app) in &apps {
                actions.push(view.button(
                    &format!("Open in {label}"),
                    "open-with",
                    json!({"path":path,"appPath":app}),
                ));
            }
        }
        actions.push(view.button("Open Folder", "open", json!(path)));
        actions.push(view.button("Copy Path", "copy", json!(path)));
        let subtitle = format!(
            "{} / {} / {}",
            text(repo, "kind"),
            text(repo, "branch"),
            path
        );
        rows.push(row(&index.to_string(), name, &subtitle, actions));
    }
    let empty = if state["configured"] == true {
        "No matching repositories"
    } else {
        "Configure a scan path in Preferences"
    };
    let title = if remove { "Remove Repo" } else { "List Repos" };
    let mut root = list("Search repositories", query, rows, empty);
    if state["truncated"] == true {
        root["props"]["searchBarPlaceholder"] = json!("Search repositories (scan limit reached)");
    }
    Ok(view.finish(state, title, root))
}

async fn reload(state: &mut Value, directories: Vec<PathBuf>) -> Result<(), String> {
    let depth = text(&state["preferences"], "repoScanDepth")
        .parse::<usize>()
        .unwrap_or(3)
        .clamp(2, 6);
    let modules = state["preferences"]["includeSubmodules"] == true;
    state["configured"] = json!(!directories.is_empty());
    let (repos, truncated) = tokio::task::spawn_blocking(move || {
        let (repos, truncated) = scan(directories, depth, modules);
        let repos: Vec<Value> = repos.into_iter().map(|(path, kind)| {
            json!({"path":display(&path),"kind":kind.label(),"branch":branch(&path)})
        }).collect();
        (repos, truncated)
    })
    .await
    .map_err(|_| "Repository scan failed")?;
    state["repos"] = json!(repos);
    state["truncated"] = json!(truncated);
    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    cmd: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let directories = roots(&state["preferences"]);
    let values = &payload["formValues"];
    match text(route, "verb") {
        "clone" => {
            let url = Url::parse(text(values, "url").trim())
                .map_err(|_| "Enter an HTTPS repository URL")?;
            if url.scheme() != "https"
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Enter an HTTPS repository URL without embedded credentials".into());
            }
            let cwd = directories
                .iter()
                .find(|path| display(path) == text(values, "directory"))
                .ok_or("Select one of the configured scan directories")?;
            git(
                cwd,
                &["clone", "--no-recurse-submodules", "--", url.as_str()],
            )
            .await?;
            return Ok(notice(clone_form(state, &directories), "Repository cloned"));
        }
        "remove" => {
            let target = text(route, "value");
            let path = Path::new(target);
            let resolved =
                fs::canonicalize(path).map_err(|_| "Repository folder no longer exists")?;
            if display(&resolved) != target
                || !directories
                    .iter()
                    .any(|root| resolved.starts_with(root) && resolved != *root)
            {
                return Err("Repository must be inside a configured scan directory".into());
            }
            check_remove(path).await?;
            let reply = ctx
                .host(
                    "host.dialog.confirm",
                    json!({
                        "title":"Move repository to Trash?", "message":target,
                        "type":"warning", "buttons":["Cancel","Move to Trash"],
                    }),
                )
                .await?;
            if reply["response"] != 1 {
                return Ok(sdk::unchanged());
            }
            if fs::canonicalize(path).ok().as_ref() != Some(&resolved) {
                return Err("Repository folder changed during confirmation".into());
            }
            check_remove(path).await?;
            trash::delete(path)
                .map_err(|_| "Could not move repository to the operating system Trash")?;
            reload(state, directories).await?;
            return Ok(notice(render(state, true)?, "Repository moved to Trash"));
        }
        "open-with" => {
            checked(
                ctx.host("host.shell.openWithApp", route["value"].clone())
                    .await?,
            )?;
            return Ok(sdk::unchanged());
        }
        _ => (),
    }
    if cmd == "clone-repo" {
        return Ok(clone_form(state, &directories));
    }
    if matches!(op, RUN | REFRESH) {
        reload(state, directories).await?;
    }
    render(state, cmd == "remove-repo")
}
