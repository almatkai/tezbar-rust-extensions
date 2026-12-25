//! Search in Markdown collections with the `qmd` program, and the care of its collections.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use crate::{places, process};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod reading;

/// Tezbar ends a command after five minutes, so long work has to end before that.
const LONG: u64 = 280;
const MASK: &str = "**/*.md";
const HISTORY: &str = "history";
const OPTIONS: &str = "options";
const RESULTS: usize = 500;

struct Notes;

struct Qmd {
    program: PathBuf,
    path: Option<std::ffi::OsString>,
}

fn typed_program(payload: &Value, setting: &str, name: &str) -> Result<Option<PathBuf>, Fault> {
    let raw = kit::pref(payload, setting);
    if raw.is_empty() {
        return Ok(None);
    }
    let missing = || Fault::setup(&format!("{name} Not Found"), format!("There is no program {raw}. Change the path in the extension settings, or clear it to search the usual places."));
    places::program_at(&raw).map(Some).ok_or_else(missing)
}

/// How QMD can be installed here: a program and its arguments.
fn installer(bun: Option<PathBuf>) -> Option<(PathBuf, Vec<&'static str>)> {
    // QMD built for Node can load the extension that semantic search needs on a Mac.
    let npm = places::program("npm").map(|npm| (npm, vec!["install", "-g", "@tobilu/qmd"]));
    npm.or_else(|| Some((bun.or_else(|| places::program("bun"))?, vec!["install", "-g", "@tobilu/qmd"])))
}

fn command_line(program: &Path, args: &[&str]) -> String {
    format!("{} {}", program.file_stem().unwrap_or_default().to_string_lossy(), args.join(" "))
}

fn not_installed(bun: Option<PathBuf>) -> Fault {
    let title = "QMD Is Not Installed";
    let fault = match installer(bun) {
        Some((program, args)) => {
            Fault::titled(title, format!("This extension works with the program QMD. It can be installed with “{}”.", command_line(&program, &args))).with("Install QMD", "install", Value::Null)
        }
        None => Fault::titled(title, "This extension works with the program QMD, which needs Bun or Node.js. Install one of them first, then come back and refresh.").with("Get Bun", "open", "https://bun.sh").with("Get Node.js", "open", "https://nodejs.org/en/download"),
    };
    fault.with("About QMD", "open", "https://github.com/tobi/qmd")
}

/// Text that starts with a dash would be taken for an option.
fn guarded<'a>(command: &[&'a str], free: &[&'a str]) -> Vec<&'a str> {
    let dash = free.iter().any(|text| text.starts_with('-')).then_some("--");
    command.iter().copied().chain(dash).chain(free.iter().copied()).collect()
}

fn failure(title: &str, done: &process::Output) -> Fault {
    match reading::hint(&format!("{}\n{}", done.stderr, done.stdout)) {
        Some((title, message)) => Fault::titled(title, message),
        None => Fault::titled(title, done.reason()),
    }
}

impl Qmd {
    fn find(payload: &Value) -> Result<Self, Fault> {
        let bun = typed_program(payload, "bunExecutablePath", "Bun")?;
        let Some(program) = typed_program(payload, "qmdExecutablePath", "QMD")?.or_else(|| places::program("qmd")) else {
            return Err(not_installed(bun));
        };
        // The program starts itself with the Bun or Node that comes first in the PATH.
        let usual = places::environment(&program).into_iter().find(|(name, _)| *name == "PATH").map(|(_, path)| path).unwrap_or_default();
        let folder = bun.as_deref().and_then(Path::parent).map(Path::to_path_buf);
        let path = folder.and_then(|folder| std::env::join_paths(std::iter::once(folder).chain(std::env::split_paths(&usual))).ok());
        Ok(Self { program, path })
    }

    async fn run(&self, args: &[&str], seconds: u64) -> Result<process::Output, Fault> {
        let mut job = process::Job::new(&self.program, args).set("NO_COLOR", "1").seconds(seconds);
        if let Some(path) = &self.path {
            job = job.set("PATH", path);
        }
        if !self.program.components().any(|part| part.as_os_str() == ".bun") {
            // With this variable a QMD made for Node would start with Bun and fail.
            job = job.unset("BUN_INSTALL");
        }
        Ok(job.run().await?)
    }

    /// The output of a command that changes something.
    async fn done(&self, args: &[&str], seconds: u64, trouble: &str) -> Result<process::Output, Fault> {
        let done = self.run(args, seconds).await?;
        // QMD can crash while it closes, after the work is done.
        if done.success || done.stdout.contains('✓') { Ok(done) } else { Err(failure(trouble, &done)) }
    }

    /// The output of a command that shows something.
    async fn show(&self, args: &[&str], trouble: &str) -> Result<String, Fault> {
        let done = self.run(args, 30).await?;
        if done.success || !done.stdout.trim().is_empty() { Ok(done.stdout) } else { Err(failure(trouble, &done)) }
    }

    async fn collections(&self) -> Result<Vec<Value>, Fault> {
        let mut found = reading::collections(&self.show(&["collection", "list"], "Could Not Read the Collections").await?);
        let folders = folders().await;
        for collection in &mut found {
            let folder = folders.iter().find(|(name, _)| name == text(collection, "name")).map(|(_, folder)| places::expand(folder));
            // Without a known folder there is nothing to warn about.
            collection["missing"] = json!(folder.as_ref().is_some_and(|folder| !folder.exists()));
            collection["folder"] = json!(folder);
        }
        Ok(found)
    }

    async fn files(&self, name: &str) -> Result<Vec<Value>, Fault> {
        let mut files = reading::files(&self.show(&guarded(&["ls"], &[name]), "Could Not Read the Files").await?);
        let folder = folders().await.into_iter().find(|(known, _)| known == name).map(|(_, folder)| folder).unwrap_or_default();
        for file in &mut files {
            file["full"] = json!(reading::inside(&folder, text(file, "path")));
        }
        Ok(files)
    }

    async fn embed(&self, name: &str) -> Result<(String, String), Fault> {
        let mut args = vec!["embed"];
        if !name.is_empty() {
            args.extend(["-c", name]);
        }
        let mut job = self.run(&args, LONG).await;
        if let Err(fault) = &mut job {
            if fault.message.contains("did not finish") {
                *fault = Fault::titled("Not All Embeddings Are Done", "It took too long, so QMD was stopped. Run this again to go on, or run “qmd embed” in a terminal.");
            }
        }
        let done = job?;
        if done.stdout.contains("already have embeddings") {
            return Ok(("Embeddings Up to Date".into(), if name.is_empty() { "Every document has them already".into() } else { name.into() }));
        }
        if !done.success && !done.stdout.contains('✓') || done.stderr.contains("sqlite-vec is not available") {
            return Err(failure("Embedding Failed", &done));
        }
        Ok(("Embeddings Generated".into(), if name.is_empty() { "Semantic search is ready".into() } else { name.into() }))
    }

    async fn update(&self, name: &str, pull: bool) -> Result<(String, String), Fault> {
        let mut args = vec!["update"];
        if !name.is_empty() {
            args.extend(["-c", name]);
        }
        if pull {
            args.push("--pull");
        }
        let done = self.done(&args, 120, "Update Failed").await?;
        let title = if name.is_empty() { "Collections Updated" } else { "Index Updated" };
        let message = match reading::waiting(&done.stdout) {
            0 if name.is_empty() => "All embeddings are up to date".to_owned(),
            0 => name.to_owned(),
            count => format!("{} without embeddings. Generate them for semantic search.", kit::count(count, "document")),
        };
        Ok((title.into(), message))
    }
}

async fn folders() -> Vec<(String, String)> {
    let path = places::home().join(".config").join("qmd").join("index.yml");
    reading::folders(&tokio::fs::read_to_string(path).await.unwrap_or_default())
}

fn database() -> PathBuf {
    places::home().join(".cache").join("qmd").join("index.sqlite")
}

fn percent(score: f64) -> String {
    format!("{:.0}%", score * 100.0)
}

fn color(score: f64) -> &'static str {
    if score > 0.7 {
        "#34C759"
    } else if score >= 0.4 {
        "#FF9500"
    } else {
        "#FF3B30"
    }
}

/// Keyword search is quick enough for every keystroke. The other two load a language model.
fn quick(screen: &Value) -> bool {
    screen["mode"] == "search"
}

async fn remember(ctx: &ExtensionContext, mode: &str, query: &str) -> Result<(), String> {
    let row = json!({"mode": mode, "query": query, "time": chrono::Utc::now().timestamp()});
    kit::change(ctx, HISTORY, move |rows| {
        let same = |old: &Value| old["mode"] == row["mode"];
        // While somebody types, each search goes on from the one before.
        let going_on = rows.iter().find(|old| same(old)).filter(|old| text(&row, "query").starts_with(text(old, "query"))).cloned();
        rows.retain(|old| !(same(old) && (old["query"] == row["query"] || Some(old) == going_on.as_ref() && row["mode"] == "search")));
        rows.insert(0, row);
        let mut kept = std::collections::HashMap::<String, usize>::new();
        rows.retain(|old| {
            let count = kept.entry(text(old, "mode").to_owned()).or_default();
            *count += 1;
            *count <= 10
        });
        Ok(())
    })
    .await
}

async fn search(ctx: &ExtensionContext, qmd: &Qmd, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let mode = text(screen, "mode").to_owned();
    if screen["options"].is_null() {
        screen["options"] = kit::saved(ctx, OPTIONS).await?.into_iter().next().unwrap_or(json!({"detail": true}));
    }
    if screen["collections"].is_null() {
        // The filter is a convenience; a search works without it.
        if let Ok(found) = qmd.collections().await {
            screen["collections"] = found.iter().map(|c| c["name"].clone()).collect();
        }
    }
    let query = text(screen, "query").trim().to_owned();
    screen["rows"] = Value::Null;
    if query.is_empty() {
        screen["history"] = kit::saved(ctx, HISTORY).await?.into_iter().filter(|row| row["mode"] == mode.as_str()).collect();
        return Ok(());
    }
    if !quick(screen) && screen["run"] != query.as_str() {
        return Ok(());
    }
    if payload["searchText"].is_string() {
        // More letters may follow; then this search is dropped before it starts a program.
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let count = Some(kit::pref(payload, "defaultResultCount")).filter(|count| ["5", "10", "20", "50"].contains(&count.as_str())).unwrap_or("10".into());
    let least = kit::pref(payload, "defaultMinScore").replace(',', ".").parse::<f64>().ok().filter(|score| *score > 0.0).map(|score| score.min(1.0).to_string());
    let collection = text(screen, "collection").to_owned();
    let mut args = vec![mode.as_str(), "-n", &count];
    if !collection.is_empty() {
        args.extend(["-c", &collection]);
    }
    if let Some(least) = &least {
        args.extend(["--min-score", least]);
    }
    for (key, flag) in [("full", "--full"), ("lines", "--line-numbers"), ("all", "--all")] {
        if screen["options"][key] == true {
            args.push(flag);
        }
    }
    args.push("--json");
    let done = qmd.run(&guarded(&args, &[&query]), if quick(screen) { 30 } else { 120 }).await?;
    if done.cut {
        return Err(Fault::titled("Too Many Results", "The answer was too long to read. Limit the results or hide full documents.").with("Limit Results", "limit", Value::Null));
    }
    let found = reading::results(&done.stdout).or_else(|| (done.success && done.stdout.trim().is_empty()).then(Vec::new));
    let found = found.ok_or_else(|| failure("Search Failed", &done))?;
    let hint = reading::hint(&done.stderr).map(|(_, message)| message);
    let (total, folders) = (found.len(), folders().await);
    let room = (1_000_000 / total.clamp(1, RESULTS)).min(16_000);
    let rows = move || found.iter().take(RESULTS).map(|raw| reading::result(raw, &folders, room)).collect::<Vec<_>>();
    screen["rows"] = tokio::task::spawn_blocking(rows).await.map_err(|error| error.to_string())?.into();
    screen["total"] = json!(total);
    screen["hint"] = json!(hint);
    remember(ctx, &mode, &query).await?;
    Ok(())
}

/// Open, show and copy a file that may be gone.
fn file_actions(view: &mut View, label: &str, path: &str) -> Vec<String> {
    let folder = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };
    vec![view.action(label, "file", path), view.action(folder, "reveal", path), kit::copy(view, "Copy Path", path, "Path Copied")]
}

fn result_row(row: &Value, index: usize, options: &Value, view: &mut View) -> Value {
    let (id, path, full) = (text(row, "id"), text(row, "path"), text(row, "full"));
    let mut actions = if row["exists"] == true { file_actions(view, "Open in Editor", full) } else { vec![] };
    if row["exists"] != true && !full.is_empty() {
        actions.push(kit::copy(view, "Copy Path", full, "Path Copied"));
    }
    if !id.is_empty() {
        actions.push(view.action("Copy Content", "content", id));
        actions.push(kit::copy(view, "Copy Document Id", id, "Document Id Copied"));
    }
    for (key, on, off) in [
        ("full", "Hide Full Document", "Show Full Document"),
        ("lines", "Hide Line Numbers", "Show Line Numbers"),
        ("all", "Limit Results", "Show All Results"),
        ("detail", "Hide Detail", "Show Detail"),
    ] {
        actions.push(view.action(if options[key] == true { on } else { off }, "option", key));
    }
    let score = row["score"].as_f64().unwrap_or(0.0);
    let title = Some(text(row, "title")).filter(|title| !title.is_empty()).unwrap_or(path);
    let icon = kit::glyph("▤", if row["exists"] == true { "primarytext" } else { "secondarytext" });
    let mut item = Row { id: &format!("{index}-{id}"), title, icon, accessories: vec![kit::tag(percent(score), color(score))], actions, ..Row::default() }.build();
    if options["detail"] == true {
        let body = text(row, "text");
        // A picture would be loaded just by looking at the result.
        let markdown = if options["lines"] == true { kit::fenced(body, "") } else { body.replace("![", "[") };
        let facts = [
            ("Collection", text(row, "collection").to_owned()),
            ("Path", path.to_owned()),
            ("About", text(row, "about").to_owned()),
            ("Context", text(row, "place").to_owned()),
            ("DocID", id.to_owned()),
            ("Score", percent(score)),
        ];
        kit::aside(&mut item, &markdown, &facts);
    }
    item
}

fn search_page(screen: &Value, view: &mut View) -> Page {
    let (title, slow) = match text(screen, "mode") {
        "search" => ("Keyword Search", None),
        "vsearch" => ("Semantic Search", Some("meaning")),
        _ => ("Hybrid Search", Some("keywords and meaning")),
    };
    let query = text(screen, "query").trim();
    let (options, collections) = (&screen["options"], array(&screen["collections"]));
    let (rows, shown) = (array(&screen["rows"]), kit::shown(screen));
    let children = if query.is_empty() {
        let mut rows = vec![];
        for (index, row) in array(&screen["history"]).iter().enumerate() {
            let past = text(row, "query");
            let when = row["time"].as_i64().and_then(|time| chrono::DateTime::from_timestamp(time, 0));
            let when = when.map(|time| time.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string()).unwrap_or_default();
            let actions = vec![view.action("Search Again", "again", past), kit::danger(view, "Clear History", "clear-history", Value::Null)];
            rows.push(Row { id: &format!("past-{index}"), title: past, icon: kit::glyph("↺", "secondarytext"), accessories: vec![kit::note(when)], actions, ..Row::default() }.build());
        }
        let message = match collections.len() as u64 {
            0 => "Add a collection first; then its documents can be searched.".to_owned(),
            count => format!("Type to search {} by {}.", kit::count(count, "collection"), slow.unwrap_or("keywords")),
        };
        let actions = if collections.is_empty() { vec![view.action("Add Collection", "push", json!({"kind": "collection"}))] } else { vec![] };
        vec![ui::section("Recent Searches", kit::rows_or(rows, title, &message, &actions))]
    } else if screen["rows"].is_null() {
        let actions = vec![view.action("Run Search", "run", Value::Null)];
        let row = Row { id: "run", title: &format!("Search for “{query}”"), subtitle: "Press Enter to run the search", icon: kit::glyph("⌕", "blue"), actions, ..Row::default() };
        vec![ui::section("Ready to Search", vec![row.build()])]
    } else {
        let total = screen["total"].as_u64().unwrap_or(0);
        let found = rows.iter().take(shown).enumerate().map(|(index, row)| result_row(row, index, options, view)).collect();
        let advice = match screen["mode"].as_str() {
            Some("search") => "No document has these keywords. Semantic Search finds documents by meaning.",
            Some("vsearch") => "Try other words, or Hybrid Search, which also looks for keywords.",
            _ => "Try broader words, or check your collections.",
        };
        let actions = [kit::refresh(view)];
        let hint = screen["hint"].as_str();
        let found = kit::rows_or(found, "No Results", hint.unwrap_or(advice), &actions);
        let part = if total > RESULTS as u64 { format!("first {RESULTS} of {total}") } else { total.to_string() };
        vec![ui::section(&hint.map_or(format!("Results ({part})"), |hint| format!("Results ({part}) · {hint}")), found)]
    };
    let mut choices = vec![(String::new(), "All Collections".to_owned())];
    choices.extend(collections.iter().filter_map(Value::as_str).map(|name| (name.to_owned(), name.to_owned())));
    let mut props = kit::local(&if slow.is_some() { format!("{title}: type, then press Enter") } else { "Search your documents".into() }, rows.len() > shown);
    props["searchText"] = json!(text(screen, "query"));
    props["isShowingDetail"] = json!(!query.is_empty() && !rows.is_empty() && options["detail"] == true);
    props["searchBarAccessory"] = kit::choice(view, "Filter by collection", "collection", text(screen, "collection"), true, &choices);
    Page::new(title, kit::list(children, props))
}

fn collection_actions(collection: &Value, view: &mut View) -> Vec<String> {
    let name = text(collection, "name");
    vec![
        view.action("Rename", "push", json!({"kind": "rename", "name": name})),
        view.action("Regenerate Embeddings", "embed", name),
        view.action("Update Index", "update", name),
        view.action("Pull & Update", "pull", name),
        kit::danger(view, "Remove Collection", "remove-collection", name),
    ]
}

fn collections_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "folder")));
    let mut rows = vec![];
    for collection in found {
        let (name, folder, missing) = (text(collection, "name"), text(collection, "folder"), collection["missing"] == true);
        let mut actions = vec![view.action("List Files", "push", json!({"kind": "files", "local": true, "name": name}))];
        if !missing && !folder.is_empty() {
            actions.push(view.action(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, "reveal", folder));
        }
        actions.push(view.action("Add Collection", "push", json!({"kind": "collection"})));
        actions.extend(collection_actions(collection, view));
        actions.push(kit::refresh(view));
        let mask = Some(text(collection, "mask")).filter(|mask| *mask != MASK).unwrap_or_default();
        let mut accessories = vec![kit::note(kit::count(collection["files"].as_u64().unwrap_or(0), "document")), kit::note(mask)];
        if missing {
            accessories.insert(0, kit::tag("Folder not found", "orange"));
        }
        let icon = if missing { kit::glyph("⚠", "orange") } else { kit::glyph("▣", "blue") };
        rows.push(Row { id: name, title: name, subtitle: folder, icon, accessories, actions, ..Row::default() }.build());
    }
    let actions = [view.action("Add Collection", "push", json!({"kind": "collection"})), kit::refresh(view)];
    let (title, message) = if array(&screen["rows"]).is_empty() { ("No Collections", "Add a folder with Markdown files to make it searchable.") } else { ("No Matches", "No collection has these words.") };
    Page::new("Collections", kit::list(kit::rows_or(rows, title, message, &actions), kit::local("Search collections", more)))
}

fn file_rows(files: &[&Value], view: &mut View) -> Vec<Value> {
    let mut rows = vec![];
    for (index, file) in files.iter().enumerate() {
        let (path, full) = (text(file, "path"), text(file, "full"));
        let actions = if full.is_empty() { vec![kit::copy(view, "Copy Path", path, "Path Copied")] } else { file_actions(view, "Open File", full) };
        let folder = path.rsplit_once('/').map_or("root", |(folder, _)| folder);
        rows.push(Row { id: &format!("{index}-{path}"), title: text(file, "title"), subtitle: path, icon: kit::glyph("▤", "secondarytext"), accessories: vec![kit::note(folder)], actions, ..Row::default() }.build());
    }
    rows
}

fn files_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| format!("{} {}", text(row, "title"), text(row, "path")));
    let rows = file_rows(&found, view);
    let actions = [kit::refresh(view)];
    let rows = kit::rows_or(rows, "No Files", "No indexed file fits.", &actions);
    let name = text(screen, "name");
    if screen["kind"] == "files" {
        return Page::new(format!("Files in {name}"), kit::list(rows, kit::local("Search files", more)));
    }
    let (collection, folder) = (&screen["collection"], text(&screen["collection"], "folder"));
    let mut open = vec![];
    if !folder.is_empty() {
        open.push(view.action(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, "reveal", folder));
        open.push(kit::copy(view, "Copy Path", folder, "Path Copied"));
    }
    open.extend(collection_actions(collection, view));
    let count = kit::count(collection["files"].as_u64().unwrap_or(0), "document");
    let head = Row { id: "collection", title: name, subtitle: folder, icon: kit::glyph("▣", "blue"), accessories: vec![kit::note(count)], actions: open, ..Row::default() }.build();
    let mut work = vec![];
    for (verb, title, subtitle, sign) in [
        ("embed", "Regenerate Embeddings", "Prepare this collection for semantic search", "✦"),
        ("update", "Update Index", "Read the files that changed", "↻"),
        ("pull", "Pull & Update", "Pull from Git first, then read what changed", "↓"),
        ("remove-collection", "Remove Collection", "Take it out of the index; the files stay", "✕"),
    ] {
        let actions = vec![if verb == "remove-collection" { kit::danger(view, title, verb, name) } else { view.action(title, verb, name) }];
        work.push(Row { id: verb, title, subtitle, icon: kit::glyph(sign, if verb == "remove-collection" { "red" } else { "secondarytext" }), actions, ..Row::default() }.build());
    }
    let title = format!("Files ({})", array(&screen["rows"]).len());
    let sections = vec![ui::section("Collection", vec![head]), ui::section("Actions", work), ui::section(&title, rows)];
    Page::new(name, kit::list(sections, kit::local("Search files", more)))
}

fn contexts_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| format!("{} {}", text(row, "path"), text(row, "description")));
    let mut rows = vec![];
    for (index, context) in found.into_iter().enumerate() {
        let (path, description) = (text(context, "path"), text(context, "description"));
        let actions = vec![
            view.action("Edit", "push", json!({"kind": "edit-context", "path": path, "description": description})),
            kit::copy(view, "Copy Path", path, "Path Copied"),
            kit::copy(view, "Copy Description", description, "Description Copied"),
            view.action("Add Context", "push", json!({"kind": "context"})),
            kit::refresh(view),
            kit::danger(view, "Remove Context", "remove-context", path),
        ];
        rows.push(Row { id: &format!("{index}-{path}"), title: path, subtitle: description, icon: kit::glyph("¶", "blue"), actions, ..Row::default() }.build());
    }
    let actions = [view.action("Add Context", "push", json!({"kind": "context"})), kit::refresh(view)];
    let (title, message) = if array(&screen["rows"]).is_empty() { ("No Contexts", "Describe a collection or a document to get better results.") } else { ("No Matches", "No context has these words.") };
    Page::new("Contexts", kit::list(kit::rows_or(rows, title, message, &actions), kit::local("Search contexts", more)))
}

fn status_page(screen: &Value, view: &mut View) -> Page {
    let status = &screen["status"];
    let (path, pending) = (text(status, "path"), status["pending"].as_u64().unwrap_or(0));
    let again = kit::refresh(view);
    let fact = |id: &str, title: &str, value: String, sign: Value, more: Vec<String>| {
        let mut actions = more;
        actions.push(again.clone());
        Row { id, title, icon: sign, accessories: vec![kit::note(value)], actions, ..Row::default() }.build()
    };
    let grey = |sign: &str| kit::glyph(sign, "secondarytext");
    let (health, sign) = if pending == 0 { ("Healthy", kit::glyph("✓", "green")) } else { ("Needs Embedding", kit::glyph("⚠", "yellow")) };
    let place = vec![view.action(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, "reveal", path), kit::copy(view, "Copy Path", path, "Path Copied")];
    let mut index = vec![fact("health", "Status", health.into(), sign, vec![]), fact("database", "Database", text(status, "size").into(), grey("▥"), place)];
    index[1]["props"]["subtitle"] = json!(path);
    if !text(status, "updated").is_empty() {
        index.push(fact("updated", "Last Updated", text(status, "updated").into(), grey("◷"), vec![]));
    }
    let mut documents = vec![
        fact("total", "Total Files", status["total"].as_u64().unwrap_or(0).to_string(), grey("▤"), vec![]),
        fact("vectors", "Embedded", status["vectors"].as_u64().unwrap_or(0).to_string(), grey("✦"), vec![]),
    ];
    if pending > 0 {
        let embed = vec![view.action("Generate Embeddings", "embed", "")];
        documents.push(fact("pending", "Pending Embeddings", pending.to_string(), kit::glyph("◷", "yellow"), embed));
    }
    let mut collections = vec![];
    for collection in array(&status["collections"]) {
        let name = text(collection, "name");
        let contexts = collection["contexts"].as_u64().filter(|count| *count > 0).map(|count| kit::count(count, "context"));
        let accessories = vec![kit::note(kit::count(collection["files"].as_u64().unwrap_or(0), "file")), kit::note(text(collection, "updated")), kit::note(contexts.unwrap_or_default())];
        let actions = vec![view.action("Manage Collection", "push", json!({"kind": "page", "local": true, "name": name})), again.clone()];
        collections.push(Row { id: &format!("collection-{name}"), title: name, subtitle: text(collection, "mask"), icon: kit::glyph("▣", "blue"), accessories, actions, ..Row::default() }.build());
    }
    let title = format!("Collections ({})", collections.len());
    let sections = vec![ui::section("Index", index), ui::section("Documents", documents), ui::section(&title, collections)];
    Page::new("QMD Status", kit::list(sections, json!({"searchBarPlaceholder": "Search status"})))
}

fn find_page(screen: &Value, view: &mut View) -> Page {
    let query = text(screen, "query").trim();
    let children = if query.is_empty() {
        vec![ui::empty("List.EmptyView", "Get Document", "Type the path of a document, like qmd://notes/idea.md, or its number, like #a1b2c3.", &[])]
    } else {
        let actions = vec![view.action("Get Document", "push", json!({"kind": "document", "asked": query}))];
        vec![Row { id: "get", title: query, subtitle: "Press Enter to get this document", icon: kit::glyph("▤", "blue"), actions, ..Row::default() }.build()]
    };
    let mut props = kit::local("Path or #docid", false);
    props["searchText"] = json!(text(screen, "query"));
    Page::new("Get Document", kit::list(children, props))
}

fn document_page(screen: &Value, view: &mut View) -> Page {
    let document = &screen["document"];
    let (title, body, path, id) = (text(document, "title"), text(document, "text"), text(document, "path"), text(document, "id"));
    let mut actions = vec![kit::copy(view, "Copy Content", body, "Content Copied")];
    if !path.is_empty() {
        actions.push(kit::copy(view, "Copy Path", path, "Path Copied"));
    }
    let number = if id.is_empty() { String::new() } else { format!("#{id}") };
    if !id.is_empty() {
        actions.push(kit::copy(view, "Copy Document Id", &number, "Document Id Copied"));
    }
    let facts = [("Path", path.to_owned()), ("DocID", number.clone()), ("Collection", text(document, "collection").to_owned())];
    // A picture would be loaded just by looking at the document.
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), body.replace("![", "["));
    Page::new(title, kit::detail(&markdown, &facts, actions))
}

fn form_page(screen: &Value, view: &mut View) -> Page {
    let field = |kind: &str, id: &str, title: &str, default: &str, hint: &str| kit::field(kind, id, title, screen, json!(default), json!({"placeholder": hint}));
    match text(screen, "kind") {
        "collection" => {
            let submit = view.submit("Add Collection", "add-collection", Value::Null);
            let picker = json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false});
            let fields = vec![
                field("TextField", "name", "Name", "", "notes"),
                kit::field("FilePicker", "path", "Folder", screen, json!([]), picker),
                field("TextArea", "context", "Context (Optional)", "", "What the documents are about; this helps the search"),
                field("TextField", "mask", "File Pattern", MASK, MASK),
            ];
            Page::new("Add Collection", kit::form(fields, vec![submit]))
        }
        "context" => {
            let submit = view.submit("Add Context", "add-context", Value::Null);
            let fields = vec![field("TextField", "path", "Path", "", "qmd://collection or qmd://collection/path/to/file.md"), field("TextArea", "description", "Description", "", "What is found there; this helps the search")];
            Page::new("Add Context", kit::form(fields, vec![submit]))
        }
        "rename" => {
            let name = text(screen, "name");
            let submit = view.submit("Rename", "rename", Value::Null);
            Page::new(format!("Rename {name}"), kit::form(vec![field("TextField", "name", "New Name", name, name)], vec![submit]))
        }
        _ => {
            let path = text(screen, "path");
            let actions = vec![view.submit("Update Context", "edit-context", Value::Null), kit::danger(view, "Remove Context", "remove-context", path)];
            Page::new("Edit Context", kit::form(vec![kit::describe("Path", path), field("TextArea", "description", "Description", text(screen, "description"), "")], actions))
        }
    }
}

fn name_error(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("Name is required".into());
    }
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    (!plain || name.starts_with('-')).then(|| "Use only letters, numbers, hyphens and underscores".into())
}

async fn add_collection(qmd: &Qmd, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (name, context, mask) = (kit::entry(payload, "name"), kit::entry(payload, "context"), kit::entry(payload, "mask"));
    let picked = &payload["formValues"]["path"];
    let folder = places::expand(picked[0].as_str().or(picked.as_str()).unwrap_or_default());
    let mut errors = vec![];
    errors.extend(name_error(name).map(|error| ("name", error)));
    if folder.as_os_str().is_empty() {
        errors.push(("path", "Folder is required".into()));
    } else if !folder.is_absolute() || !folder.is_dir() {
        errors.push(("path", "There is no such folder".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let folder = folder.to_string_lossy();
    let mut args = vec!["collection", "add", &folder, "--name", name];
    let mask = format!("--mask={mask}");
    if mask != "--mask=" && mask != format!("--mask={MASK}") {
        args.push(&mask);
    }
    qmd.done(&args, 180, "Could Not Add the Collection").await?;
    let mut note = String::new();
    if !context.is_empty() {
        let address = format!("qmd://{name}");
        let context = ui::clean_line(context, 8000);
        if let Err(fault) = qmd.done(&guarded(&["context", "add"], &[&address, &context]), 30, "").await {
            note = format!("Its context could not be saved: {}", fault.message);
        }
    }
    *screen = json!({"kind": "added", "name": name, "note": note});
    Ok(After::Said("Collection Added".into(), name.into()))
}

async fn save_context(ctx: &ExtensionContext, qmd: &Qmd, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let new = screen["kind"] == "context";
    let path = if new { kit::entry(payload, "path").to_owned() } else { text(screen, "path").to_owned() };
    // QMD lists one line for each description.
    let description = ui::clean_line(kit::entry(payload, "description"), 8000);
    let mut errors = vec![];
    if path.is_empty() {
        errors.push(("path", "Path is required".to_owned()));
    }
    if description.is_empty() {
        errors.push(("description", "Description is required".to_owned()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    if new {
        let known = reading::contexts(&qmd.show(&["context", "list"], "Could Not Read the Contexts").await?);
        let same = |context: &Value| text(context, "path").trim_end_matches('/') == path.trim_end_matches('/');
        if known.iter().any(same) && !kit::confirm(ctx, "Replace This Context?", &format!("{path} has a description already. It will be lost."), "Replace").await? {
            return Ok(After::Stay);
        }
    }
    // Adding replaces the old description, so nothing has to be removed first.
    qmd.done(&guarded(&["context", "add"], &[&path, &description]), 30, "Could Not Save the Context").await?;
    if new {
        *screen = json!({"kind": "context"});
    }
    Ok(After::Done(if new { "Context Added" } else { "Context Updated" }.into(), path))
}

impl App for Notes {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "keyword-search" => json!({"kind": "search", "mode": "search", "server": true}),
            "add-collection" => json!({"kind": "collection"}),
            "manage-collections" => json!({"kind": "collections", "local": true}),
            "add-context" => json!({"kind": "context"}),
            "manage-contexts" => json!({"kind": "contexts", "local": true}),
            "get-document" => json!({"kind": "find", "server": true}),
            "status" => json!({"kind": "status"}),
            mode => json!({"kind": "search", "mode": mode, "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let qmd = Qmd::find(payload)?;
        let name = text(screen, "name").to_owned();
        match text(screen, "kind") {
            "search" => search(ctx, &qmd, payload, screen).await?,
            "collections" => screen["rows"] = qmd.collections().await?.into(),
            "files" => screen["rows"] = qmd.files(&name).await?.into(),
            "page" => {
                let (collections, files) = tokio::join!(qmd.collections(), qmd.files(&name));
                let missing = || Fault::titled("Collection Not Found", format!("There is no collection {name} any more."));
                screen["collection"] = collections?.into_iter().find(|c| text(c, "name") == name).ok_or_else(missing)?;
                screen["rows"] = files?.into();
            }
            "contexts" => screen["rows"] = reading::contexts(&qmd.show(&["context", "list"], "Could Not Read the Contexts").await?).into(),
            "status" => {
                let trouble = "Could Not Read the Status";
                let done = qmd.run(&["status"], 30).await?;
                screen["status"] = reading::status(&done.stdout).ok_or_else(|| failure(trouble, &done))?;
            }
            "document" => {
                let asked = text(screen, "asked").to_owned();
                let done = qmd.run(&guarded(&["get", "--full", "--no-line-numbers"], &[&asked]), 30).await?;
                if done.stdout.trim().is_empty() {
                    return Err(failure("Document Not Found", &done));
                }
                screen["document"] = reading::document(&done.stdout, &asked);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "search" => search_page(screen, view),
            "collections" => collections_page(screen, view),
            "files" | "page" => files_page(screen, view),
            "contexts" => contexts_page(screen, view),
            "status" => status_page(screen, view),
            "find" => find_page(screen, view),
            "document" => document_page(screen, view),
            "added" => {
                let name = text(screen, "name");
                let actions = vec![view.action("Generate Embeddings", "embed", name), view.action("Manage Collections", "push", json!({"kind": "collections", "local": true}))];
                let body = format!("# {} is ready\n\nKeyword search works now. Semantic and hybrid search need embeddings first.\n\n{}", ui::escape_markdown(name), kit::prose(text(screen, "note")));
                Page::new("Collection Added", kit::detail(&body, &[], actions))
            }
            _ => form_page(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = data.as_str().unwrap_or_default();
        if verb == "install" {
            return install(ctx, payload).await;
        }
        let said = |(title, message)| After::Changed(title, message);
        let qmd = Qmd::find(payload)?;
        match verb {
            "run" => screen["run"] = json!(text(screen, "query").trim()),
            "again" => {
                screen["query"] = json!(name);
                screen["run"] = json!(name);
            }
            "option" | "limit" => {
                let key = if verb == "limit" { "all" } else { name };
                screen["options"][key] = json!(verb == "option" && screen["options"][key] != true);
                let options = screen["options"].clone();
                kit::change(ctx, OPTIONS, move |rows| {
                    *rows = vec![options];
                    Ok(())
                })
                .await?;
                if key == "detail" {
                    return Ok(After::Redraw);
                }
            }
            "clear-history" => {
                let mode = text(screen, "mode").to_owned();
                kit::change(ctx, HISTORY, move |rows| {
                    rows.retain(|row| text(row, "mode") != mode);
                    Ok(())
                })
                .await?;
            }
            "file" => {
                if !Path::new(name).is_file() {
                    return Err(Fault::titled("File Not Found", format!("{name} is not there any more.")));
                }
                ui::checked(ctx.host("host.shell.open", json!({"target": name})).await?, "The file could not be opened")?;
                return Ok(After::Stay);
            }
            "reveal" => {
                ui::checked(ctx.host("host.shell.reveal", json!({"path": name})).await?, "The folder could not be opened")?;
                return Ok(After::Stay);
            }
            "content" => {
                let done = qmd.run(&["get", &format!("#{name}"), "--full", "--no-line-numbers"], 30).await?;
                if done.stdout.trim().is_empty() {
                    return Err(failure("Could Not Read the Document", &done));
                }
                let document = reading::document(&done.stdout, &format!("#{name}"));
                ui::copy_text(ctx, text(&document, "text"), "").await?;
                return Ok(After::Said("Content Copied".into(), text(&document, "title").into()));
            }
            "embed" => return qmd.embed(name).await.map(said),
            "update" => return qmd.update(name, false).await.map(said),
            "pull" => return qmd.update(name, true).await.map(said),
            "add-collection" => return add_collection(&qmd, payload, screen).await,
            "add-context" | "edit-context" => return save_context(ctx, &qmd, payload, screen).await,
            "rename" => {
                let (old, new) = (text(screen, "name").to_owned(), kit::entry(payload, "name"));
                if let Some(error) = name_error(new) {
                    return Err(kit::invalid(screen, payload, &[("name", error)]));
                }
                kit::typed(screen, payload);
                if old != new {
                    qmd.done(&["collection", "rename", &old, new], 60, "Could Not Rename the Collection").await?;
                }
                return Ok(After::Done("Collection Renamed".into(), new.into()));
            }
            "remove-collection" => {
                let message = format!("“{name}” will be taken out of the index. Its files stay where they are.");
                if !kit::confirm(ctx, "Remove This Collection?", &message, "Remove").await? {
                    return Ok(After::Stay);
                }
                qmd.done(&guarded(&["collection", "remove"], &[name]), 60, "Could Not Remove the Collection").await?;
                let (title, name) = ("Collection Removed".to_owned(), name.to_owned());
                return Ok(if screen["kind"] == "page" { After::Done(title, name) } else { After::Changed(title, name) });
            }
            "remove-context" => {
                if !kit::confirm(ctx, "Remove This Context?", &format!("The description of {name} will be lost."), "Remove").await? {
                    return Ok(After::Stay);
                }
                let done = qmd.run(&guarded(&["context", "rm"], &[name]), 30).await?;
                // One that is gone already is just as well.
                if !done.success && !done.stdout.contains('✓') && !done.stderr.contains("No context found") {
                    return Err(failure("Could Not Remove the Context", &done));
                }
                let (title, name) = ("Context Removed".to_owned(), name.to_owned());
                return Ok(if screen["kind"] == "edit-context" { After::Done(title, name) } else { After::Changed(title, name) });
            }
            _ => return Err(Fault::unknown()),
        }
        Ok(After::Reload)
    }
}

async fn install(ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
    let bun = typed_program(payload, "bunExecutablePath", "Bun")?;
    let Some((program, args)) = installer(bun.clone()) else {
        return Err(not_installed(bun));
    };
    let line = command_line(&program, &args);
    if !kit::confirm(ctx, "Install QMD?", &format!("Tezbar will run “{line}”, which downloads QMD from the npm registry and installs it for your user."), "Install QMD").await? {
        return Ok(After::Stay);
    }
    let done = process::Job::new(&program, &args).seconds(200).run().await?;
    if !done.success {
        return Err(Fault::titled("Installation Failed", format!("{} Try “{line}” in a terminal.", done.reason())));
    }
    Ok(After::Changed("QMD Installed".into(), String::new()))
}

/// Puts the index into the trash. Test builds have a trash of their own.
fn discard(database: &Path) -> Result<bool, String> {
    let beside = |ending: &str| PathBuf::from(format!("{}{ending}", database.display()));
    // SQLite may keep the newest changes in two files beside the database.
    let files: Vec<PathBuf> = [database.to_owned(), beside("-wal"), beside("-shm")].into_iter().filter(|path| path.is_file()).collect();
    if files.is_empty() {
        return Ok(false);
    }
    #[cfg(feature = "fixture-network")]
    {
        let trash = places::home().join("fixture-trash");
        std::fs::create_dir_all(&trash).map_err(|error| error.to_string())?;
        for file in &files {
            std::fs::rename(file, trash.join(file.file_name().unwrap_or_default())).map_err(|error| error.to_string())?;
        }
    }
    #[cfg(not(feature = "fixture-network"))]
    {
        #[allow(unused_mut)]
        let mut trash = trash::TrashContext::default();
        #[cfg(target_os = "macos")]
        {
            // The other way asks for permission to control the Finder.
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            trash.set_delete_method(DeleteMethod::NsFileManager);
        }
        trash.delete_all(&files).map_err(|error| format!("The index could not be moved to the trash: {error}"))?;
    }
    Ok(true)
}

async fn reset(ctx: &ExtensionContext) -> CoreResult {
    let nothing = "Nothing Was Deleted";
    let first = "The search index with all documents and embeddings will be removed. Your files stay where they are.";
    if !kit::confirm(ctx, "Reset QMD?", first, "Continue").await? {
        return Ok(sdk::no_view(nothing));
    }
    let second = "Embeddings can take a long time to generate again. The index goes to the trash.";
    if !kit::confirm(ctx, "Delete the Whole Index?", second, "Delete Everything").await? {
        return Ok(sdk::no_view(nothing));
    }
    let removed = tokio::task::spawn_blocking(|| discard(&database())).await.map_err(|error| error.to_string())??;
    Ok(sdk::no_view(if removed { "QMD Was Reset" } else { "QMD Has No Index" }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(command, "update-collections" | "generate-embeddings" | "cleanup" | "reset") {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        if command == "reset" {
            return reset(ctx).await;
        }
        let qmd = Qmd::find(payload).map_err(Fault::line)?;
        let result = match command {
            "update-collections" => qmd.update("", false).await,
            "generate-embeddings" => qmd.embed("").await,
            _ => qmd.done(&["cleanup"], 120, "Cleanup Failed").await.map(|_| ("Cleanup Complete".into(), "Orphaned data was removed".into())),
        };
        let (title, message) = result.map_err(Fault::line)?;
        return Ok(sdk::no_view(&format!("{title}: {message}")));
    }
    let mut payload = payload.clone();
    if let Some(fields) = payload.as_object_mut() {
        fields.insert("command".into(), command.into());
    }
    kit::serve(&Notes, ctx, op, &payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_have_colors() {
        let found = [0.71, 0.7, 0.4, 0.39].map(|score| (percent(score), color(score)));
        assert_eq!(found, [("71%".into(), "#34C759"), ("70%".into(), "#FF9500"), ("40%".into(), "#FF9500"), ("39%".into(), "#FF3B30")]);
    }

    #[test]
    fn a_dash_is_no_option() {
        assert_eq!(guarded(&["search", "--json"], &["a -b"]), ["search", "--json", "a -b"]);
        assert_eq!(guarded(&["search"], &["-x"]), ["search", "--", "-x"]);
    }

    #[test]
    fn collection_names_are_checked() {
        assert_eq!(name_error("work_docs-2"), None);
        assert!(["", "a b", "-x", "ж", "a/b"].iter().all(|name| name_error(name).is_some()));
    }

    #[test]
    fn a_reset_without_an_index_does_nothing() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(discard(&temp.path().join("index.sqlite")), Ok(false));
    }
}
