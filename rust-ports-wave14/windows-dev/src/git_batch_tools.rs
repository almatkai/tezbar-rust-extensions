//! Pulls every repository of a project folder, or shows their state side by side.
use crate::apps::{self, App};
use crate::process::Output;
use crate::{git, kit, places};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MOST: usize = 500;

/// What `git status --porcelain=v2 --branch` says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Facts {
    commit: String,
    branch: String,
    upstream: bool,
    ahead: u64,
    behind: u64,
    changes: usize,
}

fn facts(text: &str) -> Facts {
    let mut found = Facts::default();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let Some(header) = line.strip_prefix("# ") else {
            found.changes += 1;
            continue;
        };
        let (key, value) = header.split_once(' ').unwrap_or((header, ""));
        match key {
            "branch.oid" => found.commit = value.to_owned(),
            "branch.head" => found.branch = if value == "(detached)" { "detached".into() } else { value.to_owned() },
            // Only printed when the upstream branch exists.
            "branch.ab" => {
                let mut counts = value.split(' ').map(|n| n.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                (found.upstream, found.ahead, found.behind) = (true, counts.next().unwrap_or(0), counts.next().unwrap_or(0));
            }
            _ => {}
        }
    }
    found
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Waiting,
    Busy,
    Failed,
    Uncommitted,
    Updated,
    Current,
    Diverged,
    Ahead,
    Behind,
    NoUpstream,
    Clean,
}

impl State {
    /// Sections in the order they are shown.
    const ALL: [(Self, &'static str, &'static str, &'static str); 11] = [
        (Self::Failed, "Failed", "XMarkCircle", "red"),
        (Self::Uncommitted, "Uncommitted Changes", "ExclamationMarkCircle", "yellow"),
        (Self::Updated, "Updated", "CheckmarkCircle", "green"),
        (Self::Current, "Up to Date", "CheckmarkCircle", "SecondaryText"),
        (Self::Diverged, "Diverged", "ExclamationMarkCircle", "orange"),
        (Self::Ahead, "Ahead", "ArrowUp", "#3b82f6"),
        (Self::Behind, "Behind", "ArrowDown", "#a855f7"),
        (Self::NoUpstream, "No Upstream", "QuestionMarkCircle", "SecondaryText"),
        (Self::Clean, "Clean", "CheckmarkCircle", "green"),
        (Self::Busy, "Working", "Circle", "#3b82f6"),
        (Self::Waiting, "Waiting", "Circle", "SecondaryText"),
    ];

    fn of(facts: &Facts) -> Self {
        match (facts.changes, facts.upstream, facts.ahead, facts.behind) {
            (1.., ..) => Self::Uncommitted,
            (_, false, ..) => Self::NoUpstream,
            (_, _, 1.., 1..) => Self::Diverged,
            (_, _, 1.., _) => Self::Ahead,
            (_, _, _, 1..) => Self::Behind,
            _ => Self::Clean,
        }
    }

    fn icon(self) -> Value {
        let found = Self::ALL.iter().find(|(state, ..)| *state == self);
        found.map_or(Value::Null, |(_, _, icon, colour)| json!({"source": icon, "tintColor": colour}))
    }
}

#[derive(Clone)]
struct Repository {
    path: PathBuf,
    facts: Facts,
    state: State,
    problem: String,
}

#[derive(Default)]
struct Batch {
    repositories: Vec<Repository>,
    signal: Arc<kit::Signal>,
    started: bool,
    /// Shown once when the work under way ends.
    summary: bool,
}

static BATCHES: kit::Shelf<Mutex<Batch>> = kit::Shelf::new();

/// The line in which Git names the cause; the rest is progress and hints.
fn cause(done: &Output) -> String {
    let text = crate::process::without_credentials(&done.reason());
    let start = ["fatal: ", "error: ", "ERROR: "].iter().filter_map(|word| text.find(word)).min().unwrap_or(0);
    ui::clean_line(text.get(start..).unwrap_or(&text), 300)
}

async fn status(program: &Path, folder: &Path) -> Result<Facts, String> {
    let done = git::call(program, folder, &["status", "--porcelain=v2", "--branch"]).seconds(60).run().await?;
    if done.success { Ok(facts(&done.text())) } else { Err(cause(&done)) }
}

async fn pull(program: &Path, folder: &Path) -> Result<(Facts, State), String> {
    let before = status(program, folder).await?;
    if before.changes > 0 {
        return Ok((before, State::Uncommitted));
    }
    let done = git::call(program, folder, &["pull", "--ff-only", "--no-rebase"]).seconds(180).run().await?;
    if !done.success {
        return Err(cause(&done));
    }
    let after = status(program, folder).await?;
    let state = if after.commit == before.commit { State::Current } else { State::Updated };
    Ok((after, state))
}

/// How the chosen repositories are worked through.
#[derive(Clone, Copy, PartialEq)]
enum Task {
    Status,
    Pull,
    /// A pull whose result is shown as the new status.
    PullForStatus,
}

async fn work(batch: Arc<Mutex<Batch>>, program: PathBuf, paths: Vec<PathBuf>, task: Task, together: usize) {
    let set = |path: &Path, change: &dyn Fn(&mut Repository)| {
        let mut batch = kit::lock(&batch);
        batch.repositories.iter_mut().filter(|r| r.path == path).for_each(change);
    };
    let (mut waiting, mut running) = (paths.into_iter(), tokio::task::JoinSet::new());
    loop {
        while running.len() < together {
            let Some(path) = waiting.next() else { break };
            set(&path, &|r| r.state = State::Busy);
            let program = program.clone();
            running.spawn(async move {
                let result = match task {
                    Task::Status => status(&program, &path).await.map(|facts| (State::of(&facts), facts)),
                    Task::Pull => pull(&program, &path).await.map(|(facts, state)| (state, facts)),
                    Task::PullForStatus => pull(&program, &path).await.map(|(facts, _)| (State::of(&facts), facts)),
                };
                (path, result)
            });
        }
        let Some(ended) = running.join_next().await else { break };
        let Ok((path, result)) = ended else { continue };
        set(&path, &|r| match &result {
            Ok((state, facts)) => (r.state, r.facts, r.problem) = (*state, facts.clone(), String::new()),
            Err(reason) => (r.state, r.problem) = (State::Failed, reason.clone()),
        });
    }
}

async fn begin(ctx: &ExtensionContext, batch: &Arc<Mutex<Batch>>, only: Option<&str>, task: Task, preferences: &Value) -> Result<(), String> {
    let program = git::program()?;
    let signal = Arc::new(kit::Signal::default());
    let paths: Vec<PathBuf> = {
        let mut batch = kit::lock(batch);
        if batch.started && !batch.signal.finished() {
            return Err("Wait until the current work is finished".into());
        }
        (batch.started, batch.signal) = (true, signal.clone());
        batch.summary = task != Task::Status;
        let chosen = batch.repositories.iter_mut().filter(|r| only.is_none_or(|path| r.path.to_string_lossy() == path));
        chosen
            .map(|r| {
                (r.state, r.problem) = (State::Waiting, String::new());
                r.path.clone()
            })
            .collect()
    };
    let typed = ui::text(preferences, "maxParallelProcesses").trim().parse::<usize>();
    let together = typed.ok().filter(|n| *n > 0).unwrap_or(10).min(32);
    let work = work(batch.clone(), program, paths, task, together);
    if task == Task::Status {
        let end = signal.clone();
        ctx.spawn(async move {
            work.await;
            end.finish();
        })?;
    } else if let Err(reason) = kit::carry_on(ctx, &signal, work).await {
        signal.finish();
        return Err(reason);
    }
    kit::watch(ctx, &signal)
}

// ------------------------------------------------------------------ screens

fn groups(preferences: &Value) -> Vec<PathBuf> {
    let typed = ui::text(preferences, "projectPaths").split(',').filter(|p| !p.trim().is_empty());
    typed.map(places::expand).take(100).collect()
}

/// The repositories directly inside a project folder.
fn inside(group: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(group)?.flatten().map(|e| e.path());
    let mut found: Vec<PathBuf> = entries.filter(|path| path.join(".git").exists()).collect();
    found.sort_by_key(|path| places::key(path));
    found.truncate(MOST);
    Ok(found)
}

async fn group_list(command: &str, preferences: &Value, state: &mut Value) -> CoreResult {
    state["screen"] = json!("groups");
    let list = groups(preferences);
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let count = move || list.into_iter().map(|g| (inside(&g).map(|r| r.len()).ok(), g)).collect::<Vec<_>>();
    let counted = kit::blocking(count).await?;
    let mut rows = vec![];
    for (count, group) in counted.iter().filter(|(_, g)| kit::matches(&query, &g.to_string_lossy())) {
        let path = group.to_string_lossy();
        let first = if command == "batch-pull" { "Pull All" } else { "View Status" };
        let actions = vec![view.action(first, "open", path.as_ref()), view.action("Show in File Manager", "reveal", path.as_ref())];
        let note = count.map_or("Folder not found".into(), |n| kit::plural(n, "repository", "repositories"));
        rows.push(kit::row(&path, &places::name(group), &path, json!("Folder"), &[&note], actions));
    }
    if rows.is_empty() {
        rows.push(if counted.is_empty() {
            let settings = view.action("Open Settings", "settings", Value::Null);
            kit::nothing("No project folders set", "List the folders that hold your repositories in Project Paths, with commas between them.", &[settings])
        } else {
            kit::nothing("Nothing matches", "Try another name.", &[])
        });
    }
    let title = if command == "batch-pull" { "Batch Pull" } else { "Batch Status" };
    Ok(view.finish(state, title, kit::list("Search project folders", rows, &[])))
}

fn tags(repository: &Repository) -> Vec<String> {
    let facts = &repository.facts;
    let mut found = vec![];
    if facts.changes > 0 {
        found.push(kit::plural(facts.changes, "change", "changes"));
    }
    if facts.ahead > 0 {
        found.push(format!("↑{}", facts.ahead));
    }
    if facts.behind > 0 {
        found.push(format!("↓{}", facts.behind));
    }
    if let Some((_, title, ..)) = State::ALL.iter().find(|(state, ..)| *state == repository.state).filter(|_| found.is_empty()) {
        found.push((*title).into());
    }
    found
}

struct Screen<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    session: &'a str,
    preferences: &'a Value,
}

impl Screen<'_> {
    /// A pull is found again after the command was closed and opened; a status belongs to its session.
    fn key(&self, group: &str) -> String {
        if self.command == "batch-pull" { format!("pull {group}") } else { self.session.to_owned() }
    }

    fn batch(&self, state: &Value) -> Option<Arc<Mutex<Batch>>> {
        BATCHES.get(&self.key(ui::text(state, "group")))
    }

    async fn open(&self, group: &str, state: &mut Value) -> CoreResult {
        let folder = PathBuf::from(group);
        if !groups(self.preferences).contains(&folder) {
            return Err("That folder is no longer in the settings".into());
        }
        state["group"] = json!(group);
        let key = self.key(group);
        let running = BATCHES.get(&key).filter(|batch| !kit::lock(batch).signal.finished());
        if let Some(batch) = running {
            kit::watch(self.ctx, &kit::lock(&batch).signal)?;
        } else {
            let found = kit::blocking(move || inside(&folder)).await?.map_err(|e| format!("The folder cannot be read: {e}"))?;
            let new = |path| Repository { path, facts: Facts::default(), state: State::Waiting, problem: String::new() };
            let batch = Arc::new(Mutex::new(Batch { repositories: found.into_iter().map(new).collect(), ..Batch::default() }));
            let task = if self.command == "batch-pull" { Task::Pull } else { Task::Status };
            begin(self.ctx, &batch, None, task, self.preferences).await?;
            BATCHES.put(&key, batch);
        }
        state["screen"] = json!("group");
        state["query"] = json!("");
        self.draw(state).ok_or_else(|| "The folder could not be opened".into())
    }

    fn actions(&self, view: &mut View, repository: &Repository) -> Vec<String> {
        let path = repository.path.to_string_lossy();
        let mut opens = vec![];
        for key in ["editorApp", "editorAppAlt"] {
            if let Some(app) = App::chosen(self.preferences, key) {
                opens.push((format!("Open in {}", app.name), key));
            }
        }
        let mut actions: Vec<String> = opens.iter().map(|(title, key)| view.action(title, key, path.as_ref())).collect();
        let pull = view.action("Pull", "pull", path.as_ref());
        if self.command == "batch-pull" {
            actions.insert(0, pull);
            actions.insert(1, view.action("Pull All Again", "pull-all", Value::Null));
        } else {
            actions.push(pull);
            actions.push(view.action("Check Again", "check", Value::Null));
        }
        let terminal = apps::terminal(self.preferences).name;
        actions.push(view.action(&format!("Open in {terminal}"), "terminal", path.as_ref()));
        if !repository.facts.branch.is_empty() {
            actions.push(view.action("Copy Branch Name", "copy", repository.facts.branch.as_str()));
        }
        actions.push(view.action("Show in File Manager", "reveal", path.as_ref()));
        actions.push(view.action("Open With…", "apps", path.as_ref()));
        actions
    }

    fn draw(&self, state: &mut Value) -> Option<Value> {
        let batch = self.batch(state)?;
        let mut batch = kit::lock(&batch);
        let over = batch.signal.draw();
        let query = ui::text(state, "query").to_owned();
        let name = places::name(Path::new(ui::text(state, "group")));
        let mut view = View::default();
        let row = |view: &mut View, r: &Repository| {
            let title = places::name(&r.path);
            let subtitle = if r.problem.is_empty() { &r.facts.branch } else { &r.problem };
            let tags = tags(r);
            let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
            kit::row(&r.path.to_string_lossy(), &title, subtitle, r.state.icon(), &tags, self.actions(view, r))
        };
        let shown: Vec<&Repository> = batch
            .repositories
            .iter()
            .filter(|r| kit::matches(&query, &format!("{} {}", places::name(&r.path), r.facts.branch)))
            .collect();
        let mut sections = vec![];
        let mut counts = vec![];
        if over {
            for (kind, title, ..) in State::ALL {
                let members: Vec<&&Repository> = shown.iter().filter(|r| r.state == kind).collect();
                if members.is_empty() {
                    continue;
                }
                counts.push(format!("{} {}", members.len(), title.to_lowercase()));
                let rows = members.iter().take(kit::PAGE).map(|r| row(&mut view, r)).collect();
                sections.push(ui::section(&format!("{title} · {}", members.len()), rows));
            }
        } else {
            let left = batch.repositories.iter().filter(|r| matches!(r.state, State::Busy | State::Waiting)).count();
            let all = batch.repositories.len();
            let rows = shown.iter().take(kit::PAGE).map(|r| row(&mut view, r)).collect();
            sections.push(ui::section(&format!("{} of {all} done", all - left), rows));
        }
        if shown.is_empty() {
            let (title, detail) = if batch.repositories.is_empty() {
                ("No Git repositories", "This folder has no repositories directly inside it.")
            } else {
                ("Nothing matches", "Try another repository or branch name.")
            };
            sections = vec![kit::nothing(title, detail, &[])];
        }
        let mut root = kit::list("Repository or branch", sections, &[]);
        root["props"]["isLoading"] = json!(!over);
        kit::back(&mut view, &mut root);
        let reply = view.finish(state, &name, root);
        if over && std::mem::take(&mut batch.summary) && !counts.is_empty() {
            let good = batch.repositories.iter().all(|r| r.state != State::Failed);
            return Some(kit::with_notice(reply, &counts.join(", "), good));
        }
        Some(reply)
    }

    /// Every installed application, to open one repository with.
    async fn application_list(&self, state: &mut Value) -> CoreResult {
        let target = ui::text(state, "target").to_owned();
        let query = ui::text(state, "query").to_owned();
        let mut list = apps::installed(self.ctx).await?;
        list.retain(|app| kit::matches(&query, &app.name));
        list.sort_by_cached_key(|app| app.name.to_lowercase());
        let mut view = View::default();
        let rows = list.iter().take(kit::PAGE).enumerate().map(|(index, app)| {
            let open = view.action("Open", "open-with", json!({"name": app.name, "path": app.path}));
            kit::row(&index.to_string(), &app.name, "", json!("Square"), &[], vec![open])
        });
        let mut rows: Vec<Value> = rows.collect();
        if rows.is_empty() {
            rows.push(kit::nothing("Nothing matches", "Try another application name.", &[]));
        }
        let mut root = kit::list("Search applications", rows, &[]);
        kit::back(&mut view, &mut root);
        Ok(view.finish(state, &format!("Open {} With", places::name(Path::new(&target))), root))
    }

    async fn redraw(&self, state: &mut Value) -> CoreResult {
        match ui::text(state, "screen") {
            "apps" => return self.application_list(state).await,
            "group" => {
                if let Some(view) = self.draw(state) {
                    return Ok(view);
                }
            }
            _ => {}
        }
        group_list(self.command, self.preferences, state).await
    }

    async fn act(&self, verb: &str, data: &Value, state: &mut Value) -> CoreResult {
        let path = data.as_str().unwrap_or_default();
        match verb {
            "settings" => kit::open_settings(self.ctx).await,
            "reveal" => kit::reveal(self.ctx, path).await,
            "copy" => ui::copy_text(self.ctx, path, "Branch name copied").await,
            "open" => self.open(path, state).await,
            "back" => {
                let to = if state["screen"] == "apps" { "group" } else { "groups" };
                (state["screen"], state["query"]) = (json!(to), json!(""));
                self.redraw(state).await
            }
            "pull" | "pull-all" | "check" => {
                let batch = self.batch(state).ok_or("Open the project folder again")?;
                let task = match (verb, self.command) {
                    ("check", _) => Task::Status,
                    (_, "batch-pull") => Task::Pull,
                    _ => Task::PullForStatus,
                };
                begin(self.ctx, &batch, (verb == "pull").then_some(path), task, self.preferences).await?;
                self.redraw(state).await
            }
            "editorApp" | "editorAppAlt" => {
                let app = App::chosen(self.preferences, verb).ok_or("Choose an editor in the extension settings")?;
                apps::open_with(self.ctx, path, &app).await?;
                Ok(sdk::unchanged())
            }
            "terminal" => {
                apps::open_terminal(self.ctx, &apps::terminal(self.preferences), path).await?;
                Ok(sdk::unchanged())
            }
            "apps" => {
                (state["screen"], state["target"], state["query"]) = (json!("apps"), json!(path), json!(""));
                self.application_list(state).await
            }
            "open-with" => {
                let app = App { name: ui::text(data, "name").into(), path: ui::text(data, "path").into() };
                apps::open_with(self.ctx, ui::text(state, "target"), &app).await?;
                Ok(sdk::unchanged())
            }
            _ => Ok(sdk::unchanged()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let screen = Screen { ctx, command, session: ui::text(payload, "sessionId"), preferences: &payload["preferences"] };
    match op {
        "extension:run-command" => {
            *state = json!({});
            group_list(command, screen.preferences, state).await
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            screen.redraw(state).await
        }
        "extension:refresh-session" if state["screen"] == "group" => screen.redraw(state).await,
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => screen.act(&verb, &data, state).await,
            None => screen.redraw(state).await,
        },
        "extension:dispose-session" => {
            BATCHES.remove(screen.session);
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_text_is_understood() {
        let text = "# branch.oid abc\n# branch.head функция/один\n# branch.upstream origin/main\n# branch.ab +2 -3\n1 .M N... a\n? new file\n";
        let found = facts(text);
        assert_eq!(found, Facts { commit: "abc".into(), branch: "функция/один".into(), upstream: true, ahead: 2, behind: 3, changes: 2 });
        assert_eq!(facts("# branch.oid (initial)\n# branch.head (detached)\n# branch.ab x\n").branch, "detached");
        assert_eq!(facts(""), Facts::default());
    }

    #[test]
    fn each_repository_has_one_category() {
        let of = |changes, upstream, ahead, behind| State::of(&Facts { changes, upstream, ahead, behind, ..Facts::default() });
        assert_eq!(of(1, true, 1, 1), State::Uncommitted);
        assert_eq!(of(0, false, 0, 0), State::NoUpstream);
        assert_eq!(of(0, true, 1, 1), State::Diverged);
        assert_eq!(of(0, true, 1, 0), State::Ahead);
        assert_eq!(of(0, true, 0, 1), State::Behind);
        assert_eq!(of(0, true, 0, 0), State::Clean);
    }

    #[test]
    fn a_failure_names_its_cause_without_secrets() {
        let done = Output { success: false, stdout: vec![], stderr: b"From x\nfatal: unable to access 'https://u:pw@h.example/r/': no\n".to_vec() };
        assert_eq!(cause(&done), "fatal: unable to access 'https://h.example/r/': no");
        assert_eq!(cause(&Output { success: false, stdout: vec![], stderr: vec![] }), "it gave no reason");
    }

    #[test]
    fn project_paths_are_split_and_expanded() {
        let found = groups(&json!({"projectPaths": " ~/a b , ,~/в/ "}));
        assert_eq!(found, [places::home().join("a b"), places::home().join("в")]);
    }
}
