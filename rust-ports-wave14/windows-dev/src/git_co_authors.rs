//! `Co-authored-by:` lines for commit messages, from a private list of people.
use crate::{git, kit, places};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "authors";
const MOST_REPOSITORIES: usize = 500;
const MOST_FOLDERS: usize = 100_000;
const MOST_FOUND: usize = 5000;
/// After this many days a use counts half.
const HALF_LIFE: f64 = 10.0;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Author {
    name: String,
    email: String,
    score: f64,
    used: i64,
}

impl Author {
    fn checked(name: &str, email: &str) -> Result<Self, String> {
        let (name, email) = (name.trim(), email.trim());
        if name.is_empty() {
            return Err("Type a name".into());
        }
        if name.len() > 200 || name.chars().any(|c| c.is_control() || matches!(c, '<' | '>')) {
            return Err("The name cannot be that long or contain line breaks, < or >".into());
        }
        let wrong = |c: char| c.is_control() || c.is_whitespace() || matches!(c, '<' | '>');
        let halves = email.rsplit_once('@').is_some_and(|(user, host)| !user.is_empty() && !host.is_empty());
        if !halves || email.len() > 320 || email.contains(wrong) {
            return Err("Type an email address such as dana@example.com".into());
        }
        Ok(Self { name: name.into(), email: email.into(), ..Self::default() })
    }

    fn key(&self) -> String {
        self.email.to_lowercase()
    }

    fn line(&self) -> String {
        format!("Co-authored-by: {} <{}>", self.name, self.email)
    }

    fn weight(&self, now: i64) -> f64 {
        let days = (now - self.used).max(0) as f64 / 86_400_000.0;
        self.score * 0.5f64.powf(days / HALF_LIFE)
    }
}

fn authors(store: &Value) -> Vec<Author> {
    serde_json::from_value(store["list"].clone()).unwrap_or_default()
}

fn put(list: &mut Vec<Author>, author: Author) {
    match list.iter_mut().find(|known| known.key() == author.key()) {
        Some(known) => (known.name, known.email) = (author.name, author.email),
        None => list.push(author),
    }
}

async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Author>) + Send + 'static) -> Result<(), String> {
    let save = move |store: &mut Value| {
        let mut list = authors(store);
        work(&mut list);
        store["list"] = json!(list);
        Ok(())
    };
    sdk::update_store(ctx, STORE, save).await.map(|_| ())
}

/// People, most used first.
async fn saved(ctx: &ExtensionContext) -> Result<Vec<Author>, String> {
    let mut list = authors(&sdk::read_store(ctx, STORE).await?);
    let now = chrono::Utc::now().timestamp_millis();
    list.sort_by_cached_key(|a| (std::cmp::Reverse((a.weight(now) * 1e6) as u64), a.name.to_lowercase(), a.key()));
    Ok(list)
}

fn names(state: &Value, key: &str) -> Vec<String> {
    serde_json::from_value(state[key].clone()).unwrap_or_default()
}

fn flip(state: &mut Value, key: &str, name: &str) {
    let mut list = names(state, key);
    let before = list.len();
    list.retain(|known| known != name);
    if list.len() == before {
        list.push(name.to_owned());
    }
    state[key] = json!(list);
}

fn mark(on: bool) -> Value {
    if on { json!({"source": "CheckmarkCircle", "tintColor": "green"}) } else { json!("Circle") }
}

// ------------------------------------------------------------------ the saved list

fn chosen(state: &Value, list: &[Author]) -> Vec<Author> {
    let picked = names(state, "picked");
    picked.iter().filter_map(|key| list.iter().find(|a| a.key() == *key)).cloned().collect()
}

async fn choose(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let list = saved(ctx).await?;
    let picked = chosen(state, &list);
    let query = ui::text(state, "query").to_owned();
    let found: Vec<&Author> = list.iter().filter(|a| kit::matches(&query, &format!("{} {}", a.name, a.email))).collect();
    let mut view = View::default();
    let rows = found.iter().take(kit::PAGE).map(|author| {
        let on = picked.contains(author);
        let mut actions = vec![view.action(if on { "Unselect" } else { "Select" }, "pick", author.key())];
        if !picked.is_empty() {
            actions.push(view.action("Copy Co-Author Lines", "copy", Value::Null));
            actions.push(view.action("Paste Co-Author Lines", "paste", Value::Null));
        }
        actions.push(view.action("Add New Author", "add", Value::Null));
        actions.push(view.action("Edit Author", "edit", author.key()));
        actions.push(view.action("Remove Author", "remove", author.key()));
        actions.push(view.action("Clear All Authors", "clear", Value::Null));
        kit::row(&author.key(), &author.name, &author.email, mark(on), &[], actions)
    });
    let rows: Vec<Value> = rows.collect();
    let rows = if list.is_empty() {
        let add = view.action("Add New Author", "add", Value::Null);
        vec![kit::nothing("No co-authors yet", "Add one here, or run Load Co-Authors from Folder.", &[add])]
    } else if rows.is_empty() {
        vec![kit::nothing("Nobody matches", "Try another name or email address.", &[])]
    } else {
        let mut title = if picked.is_empty() { "Co-authors".into() } else { format!("{} selected", picked.len()) };
        if found.len() > kit::PAGE {
            title.push_str(&format!(" · first {} of {}", kit::PAGE, found.len()));
        }
        vec![ui::section(&title, rows)]
    };
    Ok(view.finish(state, "Choose Co-Author", kit::list("Name or email", rows, &[])))
}

/// The form for one person. `cleared` holds the text that a saved form has to lose.
fn form(state: &mut Value, author: Option<&Author>, cleared: Option<&Value>) -> Value {
    let mut view = View::default();
    let save = view.submit("Save Author", "save", author.map_or(Value::Null, |a| json!(a.key())));
    let field = |id: &str, title: &str, hint: &str, value: &str| {
        let mut field = kit::field("Form.TextField", id, title, value, hint);
        if let Some(typed) = cleared {
            kit::clear(&mut field, ui::text(typed, id));
        }
        field
    };
    let fields = vec![
        field("name", "Name", "Dana Scully", author.map_or("", |a| &a.name)),
        field("email", "Email", "dana@example.com", author.map_or("", |a| &a.email)),
    ];
    let mut root = ui::node("Form", json!({"actionIds": [save]}), fields);
    if state["from"] == "choose" {
        kit::back(&mut view, &mut root);
    }
    view.finish(state, if author.is_some() { "Edit Author" } else { "Add Author" }, root)
}

async fn clear(ctx: &ExtensionContext) -> Result<Option<usize>, String> {
    let count = saved(ctx).await?.len();
    if count == 0 {
        return Ok(Some(0));
    }
    let detail = format!("{} will be removed. This cannot be undone.", kit::plural(count, "co-author", "co-authors"));
    if !kit::confirm(ctx, "Clear all co-authors?", &detail, "Clear").await? {
        return Ok(None);
    }
    change(ctx, Vec::clear).await?;
    Ok(Some(count))
}

async fn saved_list(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let key = data.as_str().unwrap_or_default().to_owned();
    let notice = match verb {
        "pick" => {
            flip(state, "picked", &key);
            return choose(ctx, state).await;
        }
        "back" => return choose(ctx, state).await,
        "copy" | "paste" => {
            let picked = chosen(state, &saved(ctx).await?);
            if picked.is_empty() {
                return Err("Select a co-author first".into());
            }
            let text = picked.iter().map(Author::line).collect::<Vec<_>>().join("\n");
            let reply = if verb == "copy" {
                ui::copy_text(ctx, &text, "Co-author lines copied").await?
            } else {
                kit::effect(ctx, "host.clipboard.pasteText", json!({"text": text})).await?;
                sdk::unchanged()
            };
            change(ctx, move |list| {
                let now = chrono::Utc::now().timestamp_millis();
                for author in list.iter_mut().filter(|a| picked.iter().any(|p| p.key() == a.key())) {
                    (author.score, author.used) = (author.weight(now) + 1.0, now);
                }
            })
            .await?;
            return Ok(reply);
        }
        "add" | "edit" => {
            state["query"] = json!("");
            state["from"] = json!("choose");
            let list = saved(ctx).await?;
            return Ok(form(state, list.iter().find(|a| a.key() == key), None));
        }
        "save" => {
            let typed = &payload["formValues"];
            let author = Author::checked(ui::text(typed, "name"), ui::text(typed, "email"))?;
            let notice = format!("{} saved", author.name);
            let new_key = author.key();
            change(ctx, move |list| {
                // The place of the old entry is kept when its address was corrected.
                if new_key != key && list.iter().all(|a| a.key() != new_key) {
                    if let Some(known) = list.iter_mut().find(|a| a.key() == key) {
                        known.email.clone_from(&author.email);
                    }
                } else if new_key != key {
                    list.retain(|a| a.key() != key);
                }
                put(list, author);
            })
            .await?;
            if state["from"] != "choose" {
                return Ok(kit::with_notice(form(state, None, Some(typed)), &notice, true));
            }
            notice
        }
        "remove" => {
            let list = saved(ctx).await?;
            let Some(author) = list.iter().find(|a| a.key() == key) else { return choose(ctx, state).await };
            let title = format!("Remove {}?", author.name);
            if !kit::confirm(ctx, &title, &author.email, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |list| list.retain(|a| a.key() != key)).await?;
            "Co-author removed".into()
        }
        "clear" => match clear(ctx).await? {
            None => return Ok(sdk::unchanged()),
            Some(_) => "All co-authors removed".into(),
        },
        _ => return Ok(sdk::unchanged()),
    };
    Ok(kit::with_notice(choose(ctx, state).await?, &notice, true))
}

// ------------------------------------------------------------------ loading from repositories

#[derive(Default)]
struct Progress {
    repositories: Option<usize>,
    done: usize,
    failed: usize,
    cut: bool,
    error: Option<String>,
    people: BTreeMap<String, Author>,
}

#[derive(Default)]
struct Scan {
    signal: Arc<kit::Signal>,
    progress: Mutex<Progress>,
}

static SCANS: kit::Shelf<Scan> = kit::Shelf::new();

/// Repositories in a folder and below it. Links and installed packages are not entered.
fn repositories(root: &Path) -> (Vec<PathBuf>, bool) {
    let (mut found, mut waiting, mut visited) = (vec![], vec![root.to_owned()], 0);
    while let Some(folder) = waiting.pop() {
        visited += 1;
        if visited > MOST_FOLDERS || found.len() >= MOST_REPOSITORIES {
            return (found, true);
        }
        for inner in git::folders(&folder).unwrap_or_default() {
            match places::name(&inner).as_str() {
                ".git" => found.push(folder.clone()),
                "node_modules" => {}
                _ => waiting.push(inner),
            }
        }
    }
    (found, false)
}

/// People in the output of `git shortlog -s -e`: count, tab, `Name <email>`.
fn people(text: &str) -> Vec<Author> {
    let person = |line: &str| {
        let line = line.trim();
        let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.len() == line.len() {
            return None;
        }
        let (name, email) = rest.strip_suffix('>')?.rsplit_once('<')?;
        Author::checked(name, email).ok()
    };
    text.lines().filter_map(person).collect()
}

async fn scan(work: Arc<Scan>, program: PathBuf, root: PathBuf) {
    let (found, cut) = kit::blocking(move || repositories(&root)).await.unwrap_or_default();
    {
        let mut progress = kit::lock(&work.progress);
        (progress.repositories, progress.cut) = (Some(found.len()), cut);
    }
    let mut waiting = found.into_iter();
    let mut running = tokio::task::JoinSet::new();
    loop {
        while running.len() < 6 {
            let Some(repository) = waiting.next() else { break };
            let program = program.clone();
            running.spawn(async move {
                let args = ["shortlog", "--group=author", "--group=trailer:co-authored-by", "-s", "-e", "-n", "HEAD"];
                let done = git::call(&program, &repository, &args).seconds(60).run().await?;
                if done.success { Ok(people(&done.text())) } else { Err(done.reason()) }
            });
        }
        let Some(result) = running.join_next().await else { break };
        let mut progress = kit::lock(&work.progress);
        progress.done += 1;
        match result.map_err(|e| e.to_string()).and_then(|r| r) {
            Ok(found) => {
                for author in found {
                    if progress.people.len() < MOST_FOUND {
                        progress.people.entry(author.key()).or_insert(author);
                    }
                }
            }
            Err(reason) => {
                progress.failed += 1;
                progress.error.get_or_insert(reason);
            }
        }
    }
    work.signal.finish();
}

fn source(state: &mut Value) -> Value {
    let mut view = View::default();
    let load = view.submit("Load Authors", "load", Value::Null);
    let folder = ui::text(state, "folder").to_owned();
    let root = ui::node(
        "Form",
        json!({"actionIds": [load]}),
        vec![
            kit::field("Form.TextField", "folder", "Source folder", &folder, "~/code"),
            kit::note("Type a folder. Every Git repository in it and below it is read; nothing is changed."),
        ],
    );
    state["screen"] = json!("source");
    view.finish(state, "Load Co-Authors", root)
}

/// Repositories being read, then the people found in them.
fn found(session: &str, state: &mut Value) -> Value {
    let Some(work) = SCANS.get(session) else { return source(state) };
    let over = work.signal.draw();
    let progress = kit::lock(&work.progress);
    let mut view = View::default();
    let title = "Load Co-Authors";
    if !over {
        let stop = view.action("Stop", "again", Value::Null);
        let text = match progress.repositories {
            None => "# Looking for repositories…".into(),
            Some(all) => format!("# Reading repositories…\n\n{} of {all} read, {} people so far.", progress.done, progress.people.len()),
        };
        let mut root = kit::detail(&text, &[stop]);
        root["props"]["isLoading"] = json!(true);
        return view.finish(state, title, root);
    }
    let again = view.action("Choose Another Folder", "again", Value::Null);
    let repositories = progress.repositories.unwrap_or_default();
    if progress.people.is_empty() {
        let (head, detail) = if repositories == 0 {
            ("No Git repositories found", "The folder and the folders below it hold no repository.".to_owned())
        } else if progress.failed == repositories {
            ("The repositories could not be read", progress.error.clone().unwrap_or_default())
        } else {
            ("No people found", "The repositories have no commits yet.".to_owned())
        };
        let root = kit::list("Name or email", vec![kit::nothing(head, &detail, &[again])], &[]);
        return view.finish(state, title, root);
    }
    let off = names(state, "off");
    let query = ui::text(state, "query").to_owned();
    let mut list: Vec<&Author> = progress.people.values().collect();
    list.sort_by_cached_key(|a| (a.name.to_lowercase(), a.key()));
    let all = list.len();
    let selected = list.iter().filter(|a| !off.contains(&a.key())).count();
    list.retain(|a| kit::matches(&query, &format!("{} {}", a.name, a.email)));
    let rows: Vec<Value> = list
        .iter()
        .take(kit::PAGE)
        .map(|author| {
            let on = !off.contains(&author.key());
            let actions = vec![
                view.action(if on { "Unselect" } else { "Select" }, "flip", author.key()),
                view.action("Save Selected Authors", "keep", Value::Null),
                if selected == 0 { view.action("Select All", "all", Value::Null) } else { view.action("Unselect All", "none", Value::Null) },
                again.clone(),
            ];
            kit::row(&author.key(), &author.name, &author.email, mark(on), &[], actions)
        })
        .collect();
    let mut head = format!("{selected} of {all} selected · {}", kit::plural(repositories, "repository", "repositories"));
    if progress.failed > 0 {
        head.push_str(&format!(" · {} could not be read", progress.failed));
    }
    if progress.cut {
        head.push_str(" · folder too large, only a part was read");
    }
    if list.len() > kit::PAGE {
        head.push_str(&format!(" · first {} shown", kit::PAGE));
    }
    let rows = if rows.is_empty() {
        vec![kit::nothing("Nobody matches", "Try another name or email address.", &[again])]
    } else {
        vec![ui::section(&head, rows)]
    };
    view.finish(state, title, kit::list("Name or email", rows, &[]))
}

async fn load(ctx: &ExtensionContext, typed: &str, session: &str, state: &mut Value) -> CoreResult {
    let root = places::expand(typed);
    if !root.is_absolute() {
        return Err("Type the full path of a folder, or start it with ~".into());
    }
    let look = root.clone();
    if !kit::blocking(move || look.is_dir()).await? {
        return Err("That folder does not exist".into());
    }
    let program = git::program()?;
    let work = Arc::new(Scan::default());
    SCANS.put(session, work.clone());
    kit::watch(ctx, &work.signal)?;
    ctx.spawn(scan(work, program, root))?;
    *state = json!({"screen": "found", "folder": typed.trim()});
    Ok(found(session, state))
}

async fn loading(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let session = ui::text(payload, "sessionId").to_owned();
    match verb {
        "load" => return load(ctx, ui::text(&payload["formValues"], "folder"), &session, state).await,
        "again" => {
            SCANS.remove(&session);
            state["query"] = json!("");
            return Ok(source(state));
        }
        "flip" => flip(state, "off", data.as_str().unwrap_or_default()),
        "all" => state["off"] = json!([]),
        "none" => {
            let keys = SCANS.get(&session).map(|work| kit::lock(&work.progress).people.keys().cloned().collect::<Vec<_>>());
            state["off"] = json!(keys.unwrap_or_default());
        }
        "keep" => {
            let Some(work) = SCANS.get(&session) else { return Ok(source(state)) };
            let off = names(state, "off");
            let keep: Vec<Author> = kit::lock(&work.progress).people.values().filter(|a| !off.contains(&a.key())).cloned().collect();
            if keep.is_empty() {
                return Err("Select at least one person".into());
            }
            let notice = format!("{} saved", kit::plural(keep.len(), "co-author", "co-authors"));
            change(ctx, move |list| keep.into_iter().for_each(|author| put(list, author))).await?;
            SCANS.remove(&session);
            state["query"] = json!("");
            return Ok(kit::with_notice(source(state), &notice, true));
        }
        _ => {}
    }
    Ok(found(&session, state))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = ui::text(payload, "sessionId");
    match op {
        "extension:run-command" => {
            *state = json!({});
            match command {
                "choose-coauthor" => choose(ctx, state).await,
                "add-or-edit-author" => Ok(form(state, None, None)),
                "load-co-authors" => Ok(source(state)),
                "clear-authors" => Ok(match clear(ctx).await? {
                    None => sdk::unchanged(),
                    Some(0) => sdk::no_view("There are no co-authors to clear"),
                    Some(count) => sdk::no_view(&format!("{} removed", kit::plural(count, "co-author", "co-authors"))),
                }),
                _ => Err("Unknown command".into()),
            }
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            if command == "choose-coauthor" { choose(ctx, state).await } else { Ok(found(session, state)) }
        }
        "extension:refresh-session" if state["screen"] == "found" => Ok(found(session, state)),
        "extension:dispose-session" => {
            SCANS.remove(session);
            Ok(sdk::unchanged())
        }
        "extension:invoke-action" => match (command, ui::route(state, payload)) {
            ("load-co-authors", Some((verb, data))) => loading(ctx, &verb, &data, payload, state).await,
            (_, Some((verb, data))) => saved_list(ctx, &verb, &data, payload, state).await,
            _ => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortlog_lines_become_people() {
        let found = people("   12\tДана Скалли <dana@example.com>\n     1\t<nobody@x.y>\n 3\tBot <no-at-sign>\nnoise\n 2\t7 of 9 <seven@voy.ager>\n");
        let shown: Vec<String> = found.iter().map(Author::line).collect();
        assert_eq!(shown, ["Co-authored-by: Дана Скалли <dana@example.com>", "Co-authored-by: 7 of 9 <seven@voy.ager>"]);
    }

    #[test]
    fn a_line_cannot_be_forged_through_a_field() {
        for (name, email) in [("", "a@b"), ("A\nCo-authored-by: x", "a@b"), ("A <b>", "a@b"), ("A", "a b@c"), ("A", "a@"), ("A", "@b"), ("A", "ab"), ("A", "a@b>")] {
            assert!(Author::checked(name, email).is_err(), "{name:?} {email:?}");
        }
        assert!(Author::checked(&"я".repeat(500), "a@b").is_err());
        assert_eq!(Author::checked(" Фокс 🛸 ", " f@x ").unwrap().line(), "Co-authored-by: Фокс 🛸 <f@x>");
    }

    #[test]
    fn one_address_is_one_person() {
        let mut list = vec![Author { score: 2.0, ..Author::checked("Dana", "Dana@X.com").unwrap() }];
        put(&mut list, Author::checked("Dana Scully", "dana@x.com").unwrap());
        assert_eq!((list.len(), list[0].name.as_str(), list[0].score), (1, "Dana Scully", 2.0));
    }

    #[test]
    fn use_fades_with_time() {
        let author = Author { score: 4.0, used: 0, ..Author::default() };
        assert!((author.weight(10 * 86_400_000) - 2.0).abs() < 1e-9);
        assert_eq!(author.weight(-5), 4.0);
    }

    #[test]
    fn nested_repositories_are_found() {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["a/.git/x", "a/sub/b/.git", "node_modules/p/.git", "plain"] {
            std::fs::create_dir_all(temp.path().join(folder)).unwrap();
        }
        let (mut found, cut) = repositories(temp.path());
        found.sort();
        assert_eq!((found, cut), (vec![temp.path().join("a"), temp.path().join("a").join("sub").join("b")], false));
    }
}
