//! Quick Git: status, staging, commits, branches, worktrees and submodules of one repository.
//!
//! Every screen keeps the folder it was made for, so an action always works on the repository that
//! the user sees, also if another window has chosen a different one since.
mod finder;
mod git;

use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use crate::places;
use git::{Repo, NETWORK};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const VISITS: &str = "repos";
const SHOW: &str = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };

struct Quick;

fn status_screen() -> Value {
    json!({"kind": "status", "local": true})
}

fn repos_screen() -> Value {
    json!({"kind": "repos", "local": true})
}

/// Makes `folder` the repository to work on. With `exact` it has to be a working copy itself, not
/// only a folder inside of one.
async fn select(ctx: &ExtensionContext, folder: &Path, exact: bool) -> Result<After, Fault> {
    let repo = Repo::around(folder).await?;
    if exact && repo.folder != folder {
        return Err(Fault::titled("Not Checked Out Yet", format!("{} is empty. Get its files first, for example with “git submodule update --init”.", folder.display())));
    }
    let path = repo.folder.to_string_lossy().into_owned();
    kit::remember(ctx, "repo", json!(path)).await?;
    kit::change(ctx, VISITS, move |rows| {
        let place = rows.iter().position(|row| row["path"] == path.as_str()).unwrap_or_else(|| {
            rows.push(json!({"path": path}));
            rows.len() - 1
        });
        if let Some(row) = rows.get_mut(place).and_then(Value::as_object_mut) {
            kit::visited(row);
        }
        Ok(())
    })
    .await?;
    Ok(After::Start(status_screen(), "Repo Set".into(), repo.name()))
}

/// Runs a command that changes something. The screen is read again also after a failure, because a
/// part of the work may be done.
async fn step(repo: &Repo, args: &[&str], good: &str, what: &str, bad: &str) -> After {
    match repo.run(args, NETWORK).await {
        Ok(done) if done.success => After::Changed(good.into(), what.into()),
        Ok(done) => After::Partly(bad.into(), done.reason()),
        Err(fault) => After::Partly(bad.into(), fault.message),
    }
}

/// Deletes a branch or a worktree after a question. If git finds work that would be lost, it takes
/// a second question.
async fn delete(ctx: &ExtensionContext, repo: &Repo, what: &str, name: &str, folder: &str) -> Result<After, Fault> {
    let branch = what == "branch";
    let place = if branch { format!("The branch “{name}” of {} will be deleted on this computer.", repo.name()) } else { format!("The folder {folder} with the branch “{name}” will be deleted. The branch itself stays.") };
    if !kit::confirm(ctx, &format!("Delete the {what} “{name}”?"), &place, "Delete").await? {
        return Ok(After::Stay);
    }
    let (soft, hard) = if branch { (["branch", "-d", "--", name], ["branch", "-D", "--", name]) } else { (["worktree", "remove", "--", folder], ["worktree", "remove", "--force", folder]) };
    let (good, bad) = (format!("Deleted the {what}"), format!("Could Not Delete the {what}"));
    let first = repo.run(&soft, NETWORK).await?;
    if first.success {
        return Ok(After::Changed(good, name.into()));
    }
    let reason = first.reason();
    let lost = if branch && reason.contains("not fully merged") {
        "It has commits that are on no other branch. They will be lost."
    } else if !branch && reason.contains("contains modified or untracked files") {
        "It has changes that are not committed. They will be lost."
    } else {
        return Ok(After::Partly(bad, reason));
    };
    if !kit::confirm(ctx, &format!("Force the deletion of “{name}”?"), &format!("{place} {lost}"), "Delete Anyway").await? {
        return Ok(After::Stay);
    }
    Ok(step(repo, &hard, &good, name, &bad).await)
}

/// Pushes over the branch on the server, after a question that names both branches.
async fn force_push(ctx: &ExtensionContext, repo: &Repo, branch: &str) -> Result<After, Fault> {
    let (remote, target) = repo.destination(branch).await?;
    let there = target.strip_prefix("refs/heads/").unwrap_or(&target);
    let message = format!(
        "The branch “{there}” on “{remote}” will be replaced by “{branch}” of {}. Commits that are only there are lost. Git refuses if somebody pushed since your last fetch.",
        repo.name()
    );
    if !kit::confirm(ctx, &format!("Force-Push to {remote}/{there}?"), &message, "Force Push").await? {
        return Ok(After::Stay);
    }
    // Named in full, so that no setting of git can push anything else.
    let both = format!("refs/heads/{branch}:{target}");
    Ok(step(repo, &["push", "--force-with-lease", &remote, &both], "Force-Pushed", &format!("{remote}/{there}"), "Could Not Push This Branch").await)
}

/// Actions for the whole repository.
fn general(screen: &Value, view: &mut View) -> (Vec<String>, Vec<String>) {
    let repo = &screen["repo"];
    let mut near = vec![view.action("Change Current Branch", "push", json!({"kind": "branches", "local": true, "repo": repo}))];
    kit::key(view, "b");
    if screen["modules"] == true {
        near.push(view.action("View Submodules", "push", json!({"kind": "modules", "local": true, "repo": repo})));
    }
    let mut far = vec![view.action("Push", "push-branch", Value::Null)];
    if screen["refused"] == true {
        far.push(kit::danger(view, "Force Push…", "force-push", Value::Null));
    }
    far.push(view.action("Pull", "pull", Value::Null));
    far.push(view.action("Fetch", "fetch", Value::Null));
    far.push(view.action("Change Current Repo", "push", repos_screen()));
    far.push(kit::refresh(view));
    (near, far)
}

/// `Staged: Added · Unstaged: Modified`
fn state(file: &Value) -> String {
    let part = |field: &str, word: &str| Some(git::meaning(text(file, field)).0).filter(|meaning| !meaning.is_empty()).map(|meaning| format!("{word}: {meaning}"));
    [part("staged", "Staged"), part("unstaged", "Unstaged")].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn status_page(screen: &Value, view: &mut View) -> Page {
    if !screen["repo"].is_string() {
        let actions = [view.action("Set Repo", "push", repos_screen())];
        let root = ui::empty("List.EmptyView", "Please Select a Repo", "Choose the Git repository to work on.", &actions);
        return Page::new("Git Status", kit::list(vec![root], kit::searched("", screen, false)));
    }
    let title = format!("Git Status: {}", text(screen, "name"));
    let branch = &screen["branch"];
    let (upstream, ahead, behind) = (text(branch, "upstream"), branch["ahead"].as_u64().unwrap_or_default(), branch["behind"].as_u64().unwrap_or_default());
    let (near, far) = general(screen, view);
    let words = |row: &Value| format!("{} {} {}", text(row, "path"), text(row, "from"), state(row));
    let (found, more) = kit::matching(screen, words);
    let commit = view.action("Commit Message", "push", json!({"kind": "commit", "repo": screen["repo"]}));
    kit::key(view, "return");
    let bulk = [
        view.action("Add All Files", "add-all", Value::Null),
        view.action("Unstage All Files", "unstage-all", Value::Null),
        kit::danger(view, "Reset All Unstaged Files", "reset-all", Value::Null),
        view.action("Stash All Files", "stash", Value::Null),
    ];
    let (mut rows, room) = (vec![], kit::room(found.len()));
    for file in found {
        let (path, from) = (text(file, "path"), text(file, "from"));
        let (staged, unstaged) = (text(file, "staged") != ".", text(file, "unstaged") != ".");
        let full = Path::new(text(screen, "repo")).join(path).components().collect::<PathBuf>().to_string_lossy().into_owned();
        let mut actions = vec![if unstaged { view.action("Add File", "add", path) } else { view.action("Unstage File", "unstage", json!([path, from])) }, commit.clone()];
        let diff = &screen["diffs"][path];
        if unstaged && file["tracked"] == true {
            actions.push(view.action(if diff.is_string() { "Hide Diff" } else { "Show Diff" }, "diff", path));
            kit::key(view, "d");
            actions.push(kit::danger(view, "Reset File", "reset", path));
        }
        actions.extend(near.iter().cloned());
        if file["module"] == true {
            actions.push(view.action("Switch to Submodule", "module", full.as_str()));
        }
        actions.extend(bulk.iter().chain(&far).cloned());
        actions.push(kit::copy(view, "Copy Filename", path, "Filename Copied"));
        actions.push(view.action("Open File", "open-path", full.as_str()));
        actions.push(view.action("Open With…", "push", json!({"kind": "apps", "local": true, "path": full})));
        let (sign, color) = match (staged, unstaged) {
            (true, true) => ("◑", "yellow"),
            (true, false) => ("✓", "green"),
            _ => ("○", "secondarytext"),
        };
        let shown = if from.is_empty() { path.to_owned() } else { format!("{from} → {path}") };
        let mut row = Row { id: path, title: &shown, icon: kit::glyph(sign, color), actions, ..Row::default() }.build();
        let mut markdown = String::new();
        if let Some(diff) = diff.as_str() {
            markdown = kit::fenced(&ui::bounded(diff, room.saturating_sub(300)), "diff");
            if diff.len() > room.saturating_sub(300) {
                markdown.push_str("\n\n_The diff goes on, but only its beginning is shown here._");
            }
        }
        let commits = |n: u64| if upstream.is_empty() { String::new() } else { kit::count(n, "commit") };
        let similar = file["score"].as_u64().map(|score| format!("{score}%")).unwrap_or_default();
        let facts = [
            ("File Path", path.to_owned()),
            ("Original Path", from.to_owned()),
            ("Similarity to Original", similar),
            ("Status", state(file)),
            ("Branch", text(branch, "name").to_owned()),
            ("Upstream", upstream.to_owned()),
            ("Ahead", commits(ahead)),
            ("Behind", commits(behind)),
        ];
        kit::aside(&mut row, &markdown, &facts);
        rows.push(row);
    }
    let details = !rows.is_empty();
    if rows.is_empty() {
        let actions: Vec<String> = near.into_iter().chain(far).collect();
        let (title, message) = if array(&screen["rows"]).is_empty() {
            let message = match (ahead, behind) {
                (0, 0) if upstream.is_empty() => "Nothing to commit, the working tree is clean.".to_owned(),
                (0, 0) => format!("Up to date with {upstream}."),
                (_, 0) => format!("Ahead of {upstream} by {}.", kit::count(ahead, "commit")),
                (0, _) => format!("Behind {upstream} by {}.", kit::count(behind, "commit")),
                _ => format!("Ahead of {upstream} by {} and behind by {}.", kit::count(ahead, "commit"), kit::count(behind, "commit")),
            };
            (format!("On Branch {}", text(branch, "name")), message)
        } else {
            ("No Matching File".to_owned(), "No changed file has this name.".to_owned())
        };
        rows.push(ui::empty("List.EmptyView", &title, &message, &actions));
    }
    let mut props = kit::searched("Search modified files", screen, more);
    props["isShowingDetail"] = json!(details);
    Page::new(title, kit::list(rows, props))
}

fn branches_page(screen: &Value, view: &mut View) -> Page {
    let repo = &screen["repo"];
    let (found, more) = kit::matching(screen, |row| text(row, "name").to_owned());
    let common = [
        view.action("Create New Branch", "push", json!({"kind": "branch", "repo": repo})),
        view.action("Create New Worktree", "push", json!({"kind": "worktree", "repo": repo})),
        view.action("Switch to Last Branch", "switch-last", Value::Null),
        kit::refresh(view),
    ];
    let mut rows = vec![];
    for branch in found {
        let name = text(branch, "name");
        let (current, folder) = (branch["current"] == true, text(branch, "folder"));
        let (mut actions, mut accessories) = (vec![], vec![]);
        if current {
            accessories.push(kit::tag("Current", "green"));
        } else if !folder.is_empty() {
            accessories.push(kit::note(places::short(Path::new(folder))));
            accessories.push(kit::tag("Worktree", "blue"));
            actions.push(view.action("Switch to This Worktree", "module", folder));
            actions.push(kit::danger(view, "Delete This Worktree", "delete-worktree", branch.clone()));
        } else {
            actions.push(view.action("Switch to This Branch", "switch", name));
            actions.push(kit::danger(view, "Delete This Branch", "delete-branch", name));
        }
        actions.extend(common.iter().cloned());
        let icon = kit::glyph("⑂", if current { "green" } else { "secondarytext" });
        rows.push(Row { id: name, title: name, icon, accessories, actions, ..Row::default() }.build());
    }
    let (title, message) = if array(&screen["rows"]).is_empty() { ("No Branches Yet", "The repository gets its first branch with the first commit.") } else { ("No Matching Branch", "No branch has this name.") };
    let rows = kit::rows_or(rows, title, message, &common);
    Page::new(format!("Change Branches: {}", text(screen, "name")), kit::list(rows, kit::searched("Search branches", screen, more)))
}

fn modules_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "path")));
    let mut rows = vec![];
    for module in found {
        let (name, path) = (text(module, "name"), text(module, "path"));
        let full = Path::new(text(screen, "repo")).join(path).components().collect::<PathBuf>().to_string_lossy().into_owned();
        let mut actions = vec![view.action("Switch to Submodule", "module", full)];
        if let Some(page) = git::web_page(text(module, "url")) {
            actions.push(view.action("View Remote Repo", "open", page));
        }
        let subtitle = if name == path { "" } else { path };
        rows.push(Row { id: path, title: name, subtitle, icon: kit::glyph("▱", "blue"), actions, ..Row::default() }.build());
    }
    let actions = [kit::refresh(view)];
    let rows = kit::rows_or(rows, "No Submodules", "This repository has no submodule with this name.", &actions);
    Page::new(format!("Submodules: {}", text(screen, "name")), kit::list(rows, kit::searched("Search submodules", screen, more)))
}

fn repos_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| text(row, "label").to_owned());
    let choose = view.action("Choose Specific Repo", "push", json!({"kind": "choose"}));
    let again = kit::refresh(view);
    let mut rows = vec![];
    for repo in found {
        let (path, label) = (text(repo, "path"), text(repo, "label"));
        let current = screen["current"] == path;
        let actions = vec![
            if current { view.action("Check Status", "status", Value::Null) } else { view.action("Update Repo", "repo", path) },
            view.action("Open With…", "push", json!({"kind": "apps", "local": true, "path": path})),
            view.action(SHOW, "reveal", path),
            choose.clone(),
            again.clone(),
        ];
        let accessories = if current { vec![kit::note("Current Repo")] } else { vec![] };
        rows.push(Row { id: path, title: label, icon: kit::glyph("▱", if current { "green" } else { "blue" }), accessories, actions, ..Row::default() }.build());
    }
    let place = text(screen, "place");
    if rows.is_empty() {
        let actions = [choose, view.action("Open Settings", "settings", Value::Null), again];
        let (title, message) = if array(&screen["rows"]).is_empty() {
            ("No Git Repositories", format!("There is none below {place}. Choose one yourself, or change the folder in the extension settings."))
        } else {
            ("No Matching Repository", format!("No repository below {place} has this name."))
        };
        rows.push(ui::empty("List.EmptyView", title, &message, &actions));
    } else {
        let note = if screen["cut"] == true { " (stopped before all folders were searched)" } else { "" };
        rows = vec![ui::section(&format!("Below {place}{note}"), rows)];
    }
    Page::new("Change Git Repo", kit::list(rows, kit::searched("Search git repos", screen, more)))
}

fn form_page(screen: &Value, view: &mut View) -> Page {
    let line = |id: &str, title: &str, default: &str, placeholder: &str| kit::field("TextField", id, title, screen, json!(default), json!({"placeholder": placeholder}));
    match text(screen, "kind") {
        "commit" => {
            let fields = vec![kit::describe("Repository", text(screen, "name")), kit::field("TextArea", "commitMsg", "Commit Message", screen, json!(""), json!({}))];
            let actions = vec![view.submit("Commit", "commit", Value::Null)];
            Page::new("Commit Staged Changes", kit::form(fields, actions))
        }
        "branch" => {
            let actions = vec![view.submit("Create Branch", "create-branch", Value::Null)];
            Page::new("Create New Branch", kit::form(vec![line("newBranch", "Branch Name", "", "new-branch")], actions))
        }
        "worktree" => {
            let fields = vec![line("newWorktree", "Worktree Name", "", "new-worktree"), kit::describe("", "The worktree is made next to the folder of the current repo.")];
            let actions = vec![view.submit("Create Worktree", "create-worktree", Value::Null)];
            Page::new("Create New Worktree", kit::form(fields, actions))
        }
        _ => {
            let fields = vec![
                kit::describe("", "The repo can be anywhere on this computer, also outside of the folder in the settings."),
                line("newRepo", "Repo Directory", text(screen, "current"), "Full path of the folder"),
            ];
            let actions = vec![view.submit("Set Repo", "choose", Value::Null), view.action("Unset Repo", "unset", Value::Null), view.action("Open Settings", "settings", Value::Null)];
            Page::new("Select Specific Git Repo", kit::form(fields, actions))
        }
    }
}

fn apps_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| text(row, "name").to_owned());
    let mut rows = vec![];
    for app in found {
        let actions = vec![view.action("Open", "with", text(app, "path"))];
        rows.push(Row { id: text(app, "path"), title: text(app, "name"), icon: kit::glyph("□", "blue"), actions, ..Row::default() }.build());
    }
    let rows = kit::rows_or(rows, "No Apps Found", "Try another name.", &[]);
    Page::new("Open With", kit::list(rows, kit::searched("Search apps", screen, more)))
}

/// The repositories below the folder in the settings, the ones used most first.
async fn find(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let raw = kit::pref(payload, "repo-locations");
    let place = places::expand(if raw.is_empty() { "~" } else { &raw });
    screen["place"] = json!(places::short(&place));
    screen["current"] = json!(kit::remembered(ctx, "repo").await);
    if !place.is_absolute() || !place.is_dir() {
        return Err(Fault::setup("Folder Not Found", format!("There is no folder {}. Choose another one in the extension settings.", place.display())).with("Choose Specific Repo", "push", json!({"kind": "choose"})));
    }
    let start = place.clone();
    let found = tokio::task::spawn_blocking(move || finder::search(&start, &places::home())).await.map_err(|error| error.to_string())?;
    let (visits, now) = (kit::saved(ctx, VISITS).await?, kit::now());
    let mut rows: Vec<(f64, Value)> = vec![];
    for repo in &found.repos {
        let path = repo.to_string_lossy();
        let label = match repo.strip_prefix(&place) {
            Ok(rest) if !rest.as_os_str().is_empty() => rest.display().to_string(),
            _ => places::short(repo),
        };
        let score = visits.iter().find(|row| row["path"] == *path).map_or(0.0, |row| kit::frecency(row, now));
        rows.push((score, json!({"path": path, "label": label})));
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    screen["rows"] = rows.into_iter().map(|(_, row)| row).collect();
    screen["cut"] = json!(found.cut);
    Ok(())
}

async fn load_status(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let Some(path) = kit::remembered(ctx, "repo").await else {
        screen["repo"] = Value::Null;
        return Ok(());
    };
    let change = |fault: Fault| fault.with("Change Current Repo", "push", repos_screen());
    let repo = Repo::at(PathBuf::from(&path))?;
    if !repo.folder.is_dir() {
        return Err(change(Fault::titled("Repository Not Found", format!("There is no folder {path} any more."))));
    }
    let (branch, files) = repo.status().await.map_err(change)?;
    let known = array(&screen["rows"]) == files;
    for (field, value) in [("repo", json!(path)), ("name", json!(repo.name())), ("branch", branch), ("rows", files.into()), ("modules", json!(repo.has_submodules()))] {
        screen[field] = value;
    }
    if screen["again"] == true || !known {
        screen["diffs"] = json!({});
    }
    if screen["again"] == true {
        screen["refused"] = Value::Null;
    }
    Ok(())
}

impl App for Quick {
    fn home(&self, payload: &Value) -> Value {
        if payload["command"] == "set-repo" { repos_screen() } else { status_screen() }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "status" => return load_status(ctx, screen).await,
            "repos" => return find(ctx, payload, screen).await,
            "choose" => {
                screen["current"] = json!(kit::remembered(ctx, "repo").await);
                return Ok(());
            }
            "apps" => {
                let apps = ctx.host("host.apps.list", json!({})).await?;
                screen["rows"] = array(&apps).iter().filter(|app| !text(app, "path").is_empty()).map(|app| json!({"name": app["name"], "path": app["path"]})).collect();
                return Ok(());
            }
            _ => {}
        }
        let repo = Repo::at(PathBuf::from(text(screen, "repo")))?;
        screen["name"] = json!(repo.name());
        match text(screen, "kind") {
            "branches" => screen["rows"] = repo.branches().await?.into(),
            "modules" => screen["rows"] = repo.submodules().await?.into(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "status" => status_page(screen, view),
            "branches" => branches_page(screen, view),
            "modules" => modules_page(screen, view),
            "repos" => repos_page(screen, view),
            "apps" => apps_page(screen, view),
            _ => form_page(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let target = data.as_str().unwrap_or_default();
        match verb {
            "repo" => return select(ctx, Path::new(target), false).await,
            "module" => return select(ctx, &Path::new(target).components().collect::<PathBuf>(), true).await,
            "status" => return Ok(After::Push(status_screen())),
            "choose" => {
                let folder = places::expand(kit::entry(payload, "newRepo"));
                if folder.as_os_str().is_empty() {
                    return Err(kit::invalid(screen, payload, &[("newRepo", "Enter the path of a repository".into())]));
                }
                return match select(ctx, &folder, false).await {
                    Ok(after) => Ok(after),
                    Err(fault) => Err(kit::invalid(screen, payload, &[("newRepo", format!("{}. {}", fault.title, fault.message))])),
                };
            }
            "unset" => {
                kit::remember(ctx, "repo", Value::Null).await?;
                return Ok(After::Done("Repo Unset".into(), String::new()));
            }
            "reveal" => {
                ui::checked(ctx.host("host.shell.reveal", json!({"path": target})).await?, "Tezbar could not show that folder")?;
                return Ok(After::Stay);
            }
            "with" => {
                let reply = ctx.host("host.shell.openWithApp", json!({"path": screen["path"], "appPath": target})).await?;
                ui::checked(reply, "Tezbar could not open it with this app")?;
                return Ok(After::Stay);
            }
            "open-path" => {
                if !Path::new(target).exists() {
                    return Err(Fault::titled("File Not Found", "This file does not exist any more."));
                }
                ui::checked(sdk::open(ctx, target).await?, "Tezbar could not open that file")?;
                return Ok(After::Stay);
            }
            _ => {}
        }
        let repo = Repo::at(PathBuf::from(text(screen, "repo")))?;
        let name = repo.name();
        Ok(match verb {
            "add" => step(&repo, &["add", "--", target], "File Added", target, "Could Not Add the File").await,
            "unstage" => {
                // A renamed file is two changes: the new name and the missing old one.
                let paths = array(&data).iter().filter_map(Value::as_str).filter(|path| !path.is_empty());
                let args: Vec<&str> = ["restore", "--staged", "--"].into_iter().chain(paths).collect();
                step(&repo, &args, "File Unstaged", args.get(3).copied().unwrap_or_default(), "Could Not Unstage the File").await
            }
            "reset" => {
                let message = format!("The changes in “{target}” that are not staged will be lost. This cannot be undone.");
                if !kit::confirm(ctx, "Reset This File?", &message, "Reset File").await? {
                    return Ok(After::Stay);
                }
                step(&repo, &["restore", "--", target], "File Reset", target, "Could Not Reset the File").await
            }
            "diff" => {
                let shown = screen["diffs"][target].is_string();
                let diff = if shown { Value::Null } else { json!(repo.say(&["diff", "--no-ext-diff", "--histogram", "HEAD", "--", target], "Could Not Compare the File").await?) };
                if let Some(diffs) = screen["diffs"].as_object_mut() {
                    diffs.insert(target.to_owned(), diff);
                }
                After::Redraw
            }
            "add-all" => step(&repo, &["add", "--", "."], "All Files Added", &name, "Could Not Add the Files").await,
            "unstage-all" => step(&repo, &["restore", "--staged", "--", "."], "All Files Unstaged", &name, "Could Not Unstage the Files").await,
            "reset-all" => {
                let count = array(&screen["rows"]).iter().filter(|file| file["tracked"] == true && file["unstaged"] != ".").count() as u64;
                let message = format!("All changes in {name} that are not staged will be lost, now in {}. New files that Git does not track stay. This cannot be undone.", kit::count(count, "file"));
                if !kit::confirm(ctx, "Reset All Unstaged Files?", &message, "Reset All").await? {
                    return Ok(After::Stay);
                }
                step(&repo, &["restore", "--", "."], "Unstaged Changes Reset", &name, "Could Not Reset the Files").await
            }
            "stash" => step(&repo, &["stash"], "Changes Stashed", &name, "Could Not Stash the Changes").await,
            "push-branch" => {
                let after = step(&repo, &["push"], "Remote Up to Date", &name, "Could Not Push This Branch").await;
                screen["refused"] = json!(matches!(&after, After::Partly(_, why) if why.contains("rejected")));
                after
            }
            "force-push" => {
                let branch = text(&screen["branch"], "name").to_owned();
                let after = force_push(ctx, &repo, &branch).await?;
                if matches!(after, After::Changed(..)) {
                    screen["refused"] = Value::Null;
                }
                after
            }
            "pull" => {
                screen["refused"] = Value::Null;
                step(&repo, &["pull"], "Pulled", &name, "Could Not Pull").await
            }
            "fetch" => step(&repo, &["fetch"], "Fetched", &name, "Could Not Fetch").await,
            "commit" => {
                let message = kit::entry(payload, "commitMsg").to_owned();
                if message.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("commitMsg", "Enter a message".into())]));
                }
                kit::typed(screen, payload);
                let done = repo.run(&["commit", "-m", &message], NETWORK).await?;
                if !done.success {
                    return Err(Fault::titled("Could Not Commit", done.reason()));
                }
                After::Done("Changes Committed".into(), message.lines().next().unwrap_or_default().to_owned())
            }
            "switch" => step(&repo, &["switch", "--no-guess", target], "Switched to", target, "Could Not Switch the Branch").await,
            "switch-last" => step(&repo, &["switch", "-"], "Switched to the Last Branch", "", "Could Not Switch the Branch").await,
            "delete-branch" => delete(ctx, &repo, "branch", target, "").await?,
            "delete-worktree" => delete(ctx, &repo, "worktree", text(&data, "name"), text(&data, "folder")).await?,
            "create-branch" | "create-worktree" => {
                let (field, thing) = if verb == "create-branch" { ("newBranch", "branch") } else { ("newWorktree", "worktree") };
                let new = kit::entry(payload, field).to_owned();
                if let Some(why) = git::odd_name(&new) {
                    return Err(kit::invalid(screen, payload, &[(field, format!("The name {why}"))]));
                }
                kit::typed(screen, payload);
                let beside = format!("../{new}");
                let args = if thing == "branch" { ["switch", "-c", new.as_str()] } else { ["worktree", "add", beside.as_str()] };
                let done = repo.run(&args, NETWORK).await?;
                if !done.success {
                    return Err(Fault::titled(&format!("Could Not Create the {thing}"), done.reason()));
                }
                After::Done(format!("Created the {thing}"), new)
            }
            _ => return Err(Fault::unknown()),
        })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Quick, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_diff_fits_into_the_view() {
        let rows: Vec<Value> = (0..100).map(|n| json!({"path": format!("файл {n}"), "staged": "M", "unstaged": "M", "tracked": true})).collect();
        let diffs: serde_json::Map<String, Value> = (0..100).map(|n| (format!("файл {n}"), json!("+ж\n".repeat(20_000)))).collect();
        let screen = json!({"kind": "status", "repo": "/work", "rows": rows, "diffs": diffs, "branch": {"name": "main"}});
        let page = status_page(&screen, &mut View::default());
        assert!(serde_json::to_vec(&page.root).unwrap().len() < 2_000_000);
        assert!(text(&page.root["children"][0]["children"][0]["props"], "markdown").contains("goes on"));
    }

    #[test]
    fn the_state_of_a_file_is_readable() {
        assert_eq!(state(&json!({"staged": "R", "unstaged": "M"})), "Staged: Renamed · Unstaged: Modified");
        assert_eq!(state(&json!({"staged": ".", "unstaged": "?"})), "Unstaged: Untracked");
    }
}
