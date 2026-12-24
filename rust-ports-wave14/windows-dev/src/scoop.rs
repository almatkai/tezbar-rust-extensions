//! Packages and buckets of the Scoop package manager.
//!
//! Scoop changes things slowly and does not stand two changes at once, so one change runs at a
//! time, keeps going when the command is closed, and is checked against Scoop's own list after.
use crate::process::{plain, without_credentials, Call, Tail};
use crate::{kit, places};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// One line of any of the lists; `kind` texts depend on the list.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Entry {
    name: String,
    version: String,
    latest: String,
    source: String,
    note: String,
    updated: String,
    count: String,
}

fn scoop() -> Option<PathBuf> {
    places::program("scoop")
}

/// Names go to Scoop's scripts, which would read other characters as commands or paths.
fn is_name(name: &str) -> bool {
    let good = |c: char| c.is_ascii_alphanumeric() || "._+-".contains(c);
    (1..=100).contains(&name.len()) && name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(good)
}

/// `bucket/name` when the bucket is known, so that the package picked is the one installed.
fn full_name(entry: &Entry) -> String {
    if is_name(&entry.source) { format!("{}/{}", entry.source, entry.name) } else { entry.name.clone() }
}

fn checked(name: &str) -> Result<&str, String> {
    let parts: Vec<&str> = name.split('/').collect();
    let good = parts.len() <= 2 && parts.iter().all(|part| is_name(part));
    good.then_some(name).ok_or_else(|| format!("{} is not a name Scoop can use", ui::clean_line(name, 100)))
}

/// A bucket name, optionally followed by the address of its repository.
fn bucket(typed: &str) -> Result<Vec<String>, String> {
    let words: Vec<&str> = typed.split_whitespace().collect();
    let (name, address) = match words.as_slice() {
        [name] => (*name, None),
        [name, address] => (*name, Some(*address)),
        _ => return Err("Type a bucket name such as extras, or a name and an address".into()),
    };
    if !is_name(name) {
        return Err("A bucket name has only Latin letters, digits, dots, dashes and underscores".into());
    }
    let mut parts = vec![name.to_owned()];
    if let Some(address) = address {
        let plain = address.chars().all(|c| c.is_ascii_alphanumeric() || "._~:/@+=-".contains(c));
        if !plain || !address.starts_with("https://") || tezbar_port_kit::web::safe_link(address).is_none() {
            return Err("The address must start with https:// and have no name or password in it".into());
        }
        parts.push(address.to_owned());
    }
    Ok(parts)
}

// ------------------------------------------------------------------ reading what Scoop prints

/// Rows of a PowerShell table, cut where its header words start.
fn table(text: &str, columns: &[&str]) -> Vec<Vec<String>> {
    let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
    let place = |line: &[char], word: &str| {
        let word: Vec<char> = word.chars().collect();
        line.windows(word.len()).position(|part| part == word)
    };
    let Some(header) = lines.windows(2).position(|pair| {
        columns.first().is_some_and(|word| place(&pair[0], word).is_some()) && pair[1].iter().collect::<String>().trim_start().starts_with("--")
    }) else {
        return vec![];
    };
    let starts: Vec<Option<usize>> = columns.iter().map(|word| place(&lines[header], word)).collect();
    let cell = |line: &[char], index: usize| {
        let Some(from) = starts[index] else { return String::new() };
        let to = starts.iter().flatten().filter(|start| **start > from).min().copied().unwrap_or(line.len());
        line.get(from.min(line.len())..to.min(line.len())).unwrap_or_default().iter().collect::<String>().trim().to_owned()
    };
    let rows = lines.iter().skip(header + 2).map(|line| (0..columns.len()).map(|i| cell(line, i)).collect::<Vec<_>>());
    rows.filter(|row| row.first().is_some_and(|name| !name.is_empty())).collect()
}

/// A date as `scoop export` writes it: text, `/Date(…)/`, or an object around one of them.
fn date(value: &Value) -> String {
    if value.is_object() {
        return date(&value["value"]);
    }
    let text = value.as_str().unwrap_or_default().trim();
    let digits = text.strip_prefix("/Date(").map(|rest| rest.chars().take_while(char::is_ascii_digit).collect::<String>());
    match digits.and_then(|d| d.parse().ok()).and_then(chrono::DateTime::from_timestamp_millis) {
        Some(time) => time.format("%Y-%m-%d").to_string(),
        None => text.get(..10).filter(|d| d.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(text).to_owned(),
    }
}

/// `(packages, buckets)` from `scoop export`.
fn exported(text: &str) -> Result<(Vec<Entry>, Vec<Entry>), String> {
    let start = text.find('{').ok_or("Scoop did not list its packages")?;
    let mut parts = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
    let data = parts.next().and_then(Result::ok).ok_or("Scoop's package list could not be read")?;
    let line = |value: &Value| match value {
        Value::String(text) => ui::clean_line(text, 500),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    };
    let entries = |key: &str| {
        let read = |e: &Value| Entry {
            name: line(&e["Name"]),
            version: line(&e["Version"]),
            source: line(&e["Source"]),
            note: line(&e["Info"]),
            updated: date(&e["Updated"]),
            count: line(&e["Manifests"]),
            ..Entry::default()
        };
        // PowerShell writes a list of one as the thing itself.
        let list = match &data[key] {
            Value::Array(list) => list.clone(),
            one @ Value::Object(_) => vec![one.clone()],
            _ => vec![],
        };
        let mut list: Vec<Entry> = list.iter().map(read).filter(|e| !e.name.is_empty()).collect();
        list.sort_by_cached_key(|e| e.name.to_lowercase());
        list
    };
    Ok((entries("apps"), entries("buckets")))
}

/// Results of `scoop-search`, grouped by bucket, or of the slower `scoop search` table.
fn results(text: &str) -> Vec<Entry> {
    let (mut found, mut bucket) = (vec![], String::new());
    for line in text.lines() {
        if let Some(name) = line.trim().strip_prefix('\'').and_then(|rest| rest.split_once("' bucket")) {
            bucket = name.0.to_owned();
        } else if let Some((name, rest)) = line.trim().split_once(" (").filter(|_| line.starts_with(char::is_whitespace)) {
            let (version, more) = rest.split_once(')').unwrap_or((rest, ""));
            let programs = more.split_once("includes").map_or("", |(_, p)| p.trim().trim_matches('\''));
            found.push(Entry { name: name.trim().into(), version: version.into(), source: bucket.clone(), note: programs.into(), ..Entry::default() });
        }
    }
    if found.is_empty() {
        let row = |row: Vec<String>| {
            let mut row = row.into_iter();
            let mut next = || row.next().unwrap_or_default();
            Entry { name: next(), version: next(), source: next(), note: next(), ..Entry::default() }
        };
        found = table(text, &["Name", "Version", "Source", "Binaries"]).into_iter().map(row).collect();
    }
    found.retain(|e| is_name(&e.name));
    found
}

fn outdated(text: &str) -> Vec<Entry> {
    let columns = ["Name", "Installed Version", "Latest Version", "Missing Dependencies", "Info"];
    let row = |row: Vec<String>| {
        let mut row = row.into_iter();
        let mut next = || row.next().unwrap_or_default();
        let (name, version, latest, missing, info) = (next(), next(), next(), next(), next());
        let needs = if missing.is_empty() { String::new() } else { format!("Needs {missing}") };
        let note = [needs, info].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        Entry { name, version, latest, note, ..Entry::default() }
    };
    table(text, &columns).into_iter().map(row).filter(|e| is_name(&e.name)).collect()
}

async fn ask(args: &[&str], seconds: u64) -> Result<String, String> {
    let program = scoop().ok_or("Scoop was not found")?;
    let done = Call::new(&program, args).seconds(seconds).keep(8 * 1024 * 1024).run().await?;
    if done.success { Ok(done.text()) } else { Err(format!("Scoop: {}", done.reason())) }
}

async fn search(query: &str) -> Result<Vec<Entry>, String> {
    let fast = places::program("scoop-search");
    let done = match &fast {
        Some(program) => Call::new(program, [query]).seconds(60),
        // The built-in search reads the text as a pattern, in which a plus has a meaning.
        None => Call::new(&scoop().ok_or("Scoop was not found")?, ["search", &query.replace('.', "\\.").replace('+', "\\+")]).seconds(90),
    }
    .keep(4 * 1024 * 1024)
    .run()
    .await?;
    let found = results(&done.text());
    let said = format!("{} {}", done.text(), plain(&String::from_utf8_lossy(&done.stderr))).to_lowercase();
    // Both programs end with an error code when there is nothing to show.
    let nothing = done.success || said.contains("no matches") || said.contains("couldn't find") || said.trim().is_empty();
    if found.is_empty() && !nothing { Err(format!("Scoop: {}", done.reason())) } else { Ok(found) }
}

// ------------------------------------------------------------------ changes

#[derive(Clone, Debug, PartialEq)]
enum Change {
    Install(String),
    Uninstall(String),
    Update(String),
    UpdateAll,
    AddBucket(Vec<String>),
    RemoveBucket(String),
    RefreshBuckets,
}

impl Change {
    fn arguments(&self) -> Vec<&str> {
        match self {
            Self::Install(name) => vec!["install", name],
            Self::Uninstall(name) => vec!["uninstall", name],
            Self::Update(name) => vec!["update", name],
            Self::UpdateAll => vec!["update", "*"],
            Self::AddBucket(parts) => ["bucket", "add"].into_iter().chain(parts.iter().map(String::as_str)).collect(),
            Self::RemoveBucket(name) => vec!["bucket", "rm", name],
            Self::RefreshBuckets => vec!["update"],
        }
    }

    /// `(while it runs, when it is done)`.
    fn texts(&self) -> (String, String) {
        match self {
            Self::Install(name) => (format!("Installing {name}"), format!("{name} is installed")),
            Self::Uninstall(name) => (format!("Uninstalling {name}"), format!("{name} is uninstalled")),
            Self::Update(name) => (format!("Updating {name}"), format!("{name} is up to date")),
            Self::UpdateAll => ("Updating all packages".into(), "All packages are up to date".into()),
            Self::AddBucket(parts) => {
                let name = parts.first().map_or("", String::as_str);
                (format!("Adding bucket {name}"), format!("Bucket {name} is added"))
            }
            Self::RemoveBucket(name) => (format!("Removing bucket {name}"), format!("Bucket {name} is removed")),
            Self::RefreshBuckets => ("Fetching the latest package lists".into(), "The package lists are fresh".into()),
        }
    }

    /// Scoop often ends without an error code after a failure, so its lists are asked instead.
    async fn verify(&self) -> Result<(), String> {
        let short = |name: &str| name.rsplit('/').next().unwrap_or(name).to_lowercase();
        let has = |list: &[Entry], name: &str| list.iter().find(|e| e.name.to_lowercase() == short(name)).cloned();
        let good = match self {
            Self::RefreshBuckets => true,
            Self::Update(_) | Self::UpdateAll => {
                let left = outdated(&ask(&["status"], 120).await?);
                match self {
                    Self::Update(name) => has(&left, name).is_none(),
                    _ => left.iter().all(|e| e.note.contains("Held")),
                }
            }
            _ => {
                let (packages, buckets) = exported(&ask(&["export"], 60).await?)?;
                match self {
                    Self::Install(name) => has(&packages, name).is_some_and(|e| !e.note.to_lowercase().contains("failed")),
                    Self::Uninstall(name) => has(&packages, name).is_none(),
                    Self::AddBucket(parts) => parts.first().is_some_and(|name| has(&buckets, name).is_some()),
                    Self::RemoveBucket(name) => has(&buckets, name).is_none(),
                    _ => true,
                }
            }
        };
        good.then_some(()).ok_or_else(|| "Scoop did not finish this. Its messages say why.".into())
    }
}

struct Job {
    change: Change,
    tail: Tail,
    signal: Arc<kit::Signal>,
    outcome: Mutex<Option<Result<(), String>>>,
}

static JOB: Mutex<Option<Arc<Job>>> = Mutex::new(None);

fn job() -> Option<Arc<Job>> {
    kit::lock(&JOB).clone()
}

async fn start(ctx: &ExtensionContext, change: Change) -> Result<(), String> {
    let program = scoop().ok_or("Scoop was not found")?;
    let new = Arc::new(Job { change, tail: Tail::default(), signal: Arc::default(), outcome: Mutex::new(None) });
    {
        let mut current = kit::lock(&JOB);
        if let Some(busy) = current.as_ref().filter(|job| !job.signal.finished()) {
            return Err(format!("{} is not finished yet", busy.change.texts().0));
        }
        *current = Some(new.clone());
    }
    let work = new.clone();
    let started = kit::carry_on(ctx, &new.signal, async move {
        let done = Call::new(&program, work.change.arguments()).seconds(3600).tail(&work.tail).run().await;
        let result = match done {
            Err(reason) => Err(reason),
            Ok(done) if !done.success => Err("Scoop reported an error. Its messages say why.".into()),
            Ok(_) => work.change.verify().await,
        };
        *kit::lock(&work.outcome) = Some(result);
    })
    .await;
    if let Err(reason) = started {
        new.signal.finish();
        *kit::lock(&JOB) = None;
        return Err(reason);
    }
    kit::watch(ctx, &new.signal)
}

fn job_view(state: &mut Value) -> Option<Value> {
    let job = job()?;
    let over = job.signal.draw();
    let (doing, done) = job.change.texts();
    let outcome = kit::lock(&job.outcome).clone();
    let mut view = View::default();
    let head = match &outcome {
        None if !over => format!("# {}…\n\nThis goes on when you close the command.", ui::escape_markdown(&doing)),
        None => format!("# {} stopped", ui::escape_markdown(&doing)),
        Some(Ok(())) => format!("# {}", ui::escape_markdown(&done)),
        Some(Err(reason)) => format!("# {} failed\n\n{}", ui::escape_markdown(&doing), ui::escape_markdown(reason)),
    };
    let said = without_credentials(&job.tail.text());
    let lines: Vec<&str> = said.lines().filter(|l| !l.trim().is_empty()).collect();
    let text = lines.get(lines.len().saturating_sub(200)..).unwrap_or_default().join("\n");
    let text = if text.is_empty() { head } else { format!("{head}\n\n{}", kit::fence(&text)) };
    let back = view.action(if over { "Back to List" } else { "Leave It Running" }, "reload", Value::Null);
    let mut root = kit::detail(&text, &[back]);
    root["props"]["isLoading"] = json!(!over);
    let reply = view.finish(state, "Scoop", root);
    let first_look = over && state["told"] != true;
    state["told"] = json!(over);
    Some(match outcome.filter(|_| first_look) {
        Some(Ok(())) => kit::with_notice(reply, &done, true),
        Some(Err(_)) => kit::with_notice(reply, &format!("{doing} failed"), false),
        None => reply,
    })
}

// ------------------------------------------------------------------ screens

fn entries(state: &Value, key: &str) -> Vec<Entry> {
    serde_json::from_value(state[key].clone()).unwrap_or_default()
}

/// Reads the list again. A failure is shown in place of the rows.
async fn load(command: &str, state: &mut Value) {
    let loaded = async {
        Ok::<_, String>(match command {
            "outdated" => outdated(&ask(&["status"], 110).await?),
            "installed" | "search" => exported(&ask(&["export"], 60).await?)?.0,
            "list-buckets" => {
                let buckets = exported(&ask(&["export"], 60).await?)?.1;
                if buckets.is_empty() { bucket_table(&ask(&["bucket", "list"], 60).await?) } else { buckets }
            }
            _ => vec![],
        })
    };
    state["error"] = Value::Null;
    match loaded.await {
        Ok(list) if command == "search" => state["installed"] = json!(list.into_iter().map(|e| e.name.to_lowercase()).collect::<Vec<_>>()),
        Ok(list) => state["rows"] = json!(list),
        Err(reason) => state["error"] = json!(reason),
    }
}

/// Buckets as older versions of Scoop list them; those leave them out of the export.
fn bucket_table(text: &str) -> Vec<Entry> {
    let row = |row: Vec<String>| {
        let mut row = row.into_iter();
        let mut next = || row.next().unwrap_or_default();
        Entry { name: next(), source: next(), updated: next(), count: next(), ..Entry::default() }
    };
    table(text, &["Name", "Source", "Updated", "Manifests"]).into_iter().map(row).filter(|e| is_name(&e.name)).collect()
}

fn list_view(command: &str, state: &mut Value) -> Value {
    state["screen"] = json!("list");
    let title = match command {
        "installed" => "Installed Packages",
        "outdated" => "Outdated Packages",
        "list-buckets" => "Buckets",
        _ => "Search Packages",
    };
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let mut common = vec![];
    if job().is_some_and(|job| !job.signal.finished()) {
        common.push(view.action("Show Running Change", "progress", Value::Null));
    }
    common.push(view.action("Refresh", "reload", Value::Null));
    if matches!(command, "outdated" | "search") {
        common.push(view.action("Fetch Latest Package Lists", "fetch", Value::Null));
    }
    if command == "list-buckets" {
        common.push(view.action("Add Bucket", "form", Value::Null));
    }
    let installed: Vec<String> = serde_json::from_value(state["installed"].clone()).unwrap_or_default();
    let mut list = entries(state, "rows");
    let all = list.len();
    if command != "search" {
        list.retain(|e| kit::matches(&query, &format!("{} {}", e.name, e.source)));
    }
    let mut rows = vec![];
    if command == "outdated" && all > 0 {
        let update = view.action("Update All Packages", "update-all", all);
        let actions = [update].into_iter().chain(common.iter().cloned()).collect();
        rows.push(kit::row("update-all", "Update All Packages", &format!("{} outdated", kit::plural(all, "package", "packages")), json!("ArrowUp"), &[], actions));
    }
    for (index, entry) in list.iter().take(kit::PAGE).enumerate() {
        let data = json!(entry);
        let mut actions = vec![];
        let note = |text: &str, value: &str| if value.is_empty() { String::new() } else { format!("{text}{value}") };
        let (icon, subtitle, notes) = match command {
            "installed" => {
                actions.push(view.action("Show Info", "info", data.clone()));
                actions.push(view.action("Uninstall Package", "uninstall", data));
                ("Document", entry.note.clone(), vec![entry.version.clone(), entry.source.clone(), note("Updated ", &entry.updated)])
            }
            "outdated" => {
                actions.push(view.action("Update Package", "update", data));
                actions.push(view.action("Update All Packages", "update-all", all));
                ("ArrowUp", entry.note.clone(), vec![format!("{} → {}", entry.version, entry.latest)])
            }
            "list-buckets" => {
                if tezbar_port_kit::web::safe_link(&entry.source).is_some() {
                    actions.extend(view.link_actions("Open in Browser", "Copy Address", &entry.source));
                }
                actions.push(view.action("Remove Bucket", "remove-bucket", data));
                ("Folder", entry.source.clone(), vec![note("Manifests: ", &entry.count), note("Updated: ", &entry.updated)])
            }
            _ => {
                let here = installed.contains(&entry.name.to_lowercase());
                actions.push(view.action("Show Info", "info", data.clone()));
                let change = if here { ("Uninstall Package", "uninstall") } else { ("Install Package", "install") };
                actions.push(view.action(change.0, change.1, data));
                let mark = if here { "Installed" } else { "" };
                (if here { "CheckmarkCircle" } else { "Download" }, entry.note.clone(), vec![entry.version.clone(), entry.source.clone(), mark.into()])
            }
        };
        actions.push(view.action("Copy Name", "copy", entry.name.as_str()));
        actions.extend(common.iter().cloned());
        let notes: Vec<&str> = notes.iter().map(String::as_str).collect();
        rows.push(kit::row(&format!("{index}-{}", entry.name), &entry.name, &subtitle, json!(icon), &notes, actions));
    }
    if list.len() > kit::PAGE {
        rows = vec![ui::section(&format!("First {} of {}", kit::PAGE, list.len()), rows)];
    }
    if let Some(reason) = state["error"].as_str() {
        rows = vec![kit::nothing("The list cannot be shown", reason, &common)];
    } else if list.is_empty() {
        let (title, detail) = match command {
            "search" if query.trim().is_empty() => ("Search Scoop packages", "Type a part of a package or program name."),
            _ if all > 0 || command == "search" => ("Nothing found", "Try another name."),
            "outdated" => ("Everything is up to date", "Fetch the latest package lists to be sure."),
            "list-buckets" => ("No buckets", "Add a bucket to find packages."),
            _ => ("No packages installed", "Run Search Packages to install one."),
        };
        rows = vec![kit::nothing(title, detail, &common)];
    }
    let hint = if command == "search" { "Search all buckets" } else { "Filter by name" };
    view.finish(state, title, kit::list(hint, rows, &[]))
}

fn missing(state: &mut Value) -> Value {
    state["screen"] = json!("missing");
    let mut view = View::default();
    let actions = vec![view.action("Open scoop.sh", "open", "https://scoop.sh"), view.action("Try Again", "reload", Value::Null)];
    let row = kit::nothing("Scoop was not found", "Install Scoop from scoop.sh, then try again. If it is installed, restart Tezbar.", &actions);
    view.finish(state, "Scoop", kit::list("", vec![row], &[]))
}

fn form(command: &str, state: &mut Value) -> Value {
    state["screen"] = json!("form");
    let mut view = View::default();
    let add = view.submit("Add Bucket", "add-bucket", Value::Null);
    let link = view.action("Browse Buckets", "open", "https://scoop.sh/#/buckets");
    let mut root = ui::node(
        "Form",
        json!({"actionIds": [add, link]}),
        vec![
            kit::field("Form.TextField", "bucketName", "Bucket name", "", "extras"),
            kit::note("Known buckets need only a name: extras, versions, nerd-fonts, java, games. For others add the address of the repository after the name. Only add buckets you trust."),
        ],
    );
    if command != "add-bucket" {
        kit::back(&mut view, &mut root);
    }
    view.finish(state, "Add Bucket", root)
}

/// The text of a manifest value that may be a string or nested lists of strings.
fn flat(value: &Value, between: &str) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(list) => list.iter().map(|v| flat(v, " as ")).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(between),
        _ => String::new(),
    }
}

async fn info(entry: &Entry, installed: bool, state: &mut Value) -> CoreResult {
    let name = full_name(entry);
    let text = ask(&["cat", checked(&name)?], 60).await?;
    let start = text.find('{').ok_or("Scoop has no description of this package")?;
    let mut parts = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
    let manifest = parts.next().and_then(Result::ok).ok_or("The description of this package could not be read")?;
    let license = if manifest["license"].is_object() { &manifest["license"]["identifier"] } else { &manifest["license"] };
    let facts = [
        ("Version", ui::text(&manifest, "version").to_owned()),
        ("Homepage", ui::text(&manifest, "homepage").to_owned()),
        ("License", flat(license, ", ")),
        ("Programs", flat(&manifest["bin"], ", ")),
        ("Bucket", entry.source.clone()),
        ("Notes", flat(&manifest["notes"], "\n")),
    ];
    let mut view = View::default();
    let change = if installed { ("Uninstall Package", "uninstall") } else { ("Install Package", "install") };
    let mut actions = vec![view.action(change.0, change.1, json!(entry))];
    if let Some(page) = tezbar_port_kit::web::safe_link(&facts[1].1) {
        actions.push(view.action("Open Homepage", "open", page));
    }
    let mut copy = json!({"Name": entry.name});
    for (key, value) in facts.iter().filter(|(_, value)| !value.is_empty()) {
        copy[*key] = json!(value);
    }
    actions.push(view.action("Copy Info as JSON", "copy", serde_json::to_string_pretty(&copy).unwrap_or_default()));
    let about = ui::bounded(ui::text(&manifest, "description"), 4000);
    let mut root = kit::detail(&format!("# {}\n\n{}", ui::escape_markdown(&entry.name), ui::escape_markdown(&about)), &actions);
    let labels = facts.iter().filter(|(_, value)| !value.is_empty());
    let labels = labels.map(|(key, value)| kit::label("Detail.Metadata", key, &ui::bounded(value, 2000))).collect();
    root["metadata"] = ui::node("Detail.Metadata", json!({}), labels);
    kit::back(&mut view, &mut root);
    state["screen"] = json!("info");
    Ok(view.finish(state, &entry.name, root))
}

async fn reload(command: &str, state: &mut Value) -> Value {
    if scoop().is_none() {
        return missing(state);
    }
    if command == "add-bucket" {
        return form(command, state);
    }
    load(command, state).await;
    let query = ui::text(state, "query").to_owned();
    if command == "search" && state["error"].is_null() && !query.trim().is_empty() {
        find(&query, state).await;
    }
    list_view(command, state)
}

async fn find(query: &str, state: &mut Value) {
    let query = query.trim();
    state["error"] = Value::Null;
    state["rows"] = json!([]);
    if query.is_empty() {
        return;
    }
    let good = |c: char| c.is_alphanumeric() || "._+- ".contains(c);
    if query.len() > 100 || query.starts_with('-') || !query.chars().all(good) {
        state["error"] = json!("Search with letters, digits, dots, dashes, underscores and pluses.");
        return;
    }
    match search(query).await {
        Ok(found) => state["rows"] = json!(found),
        Err(reason) => state["error"] = json!(reason),
    }
}

async fn act(ctx: &ExtensionContext, command: &str, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let text = data.as_str().unwrap_or_default().to_owned();
    let entry: Entry = serde_json::from_value(data.clone()).unwrap_or_default();
    let change = match verb {
        "open" => return ui::open_url(ctx, &text).await,
        "copy" => return ui::copy_text(ctx, &text, "Copied").await,
        "form" => return Ok(form(command, state)),
        "back" => {
            state["query"] = if command == "search" { state["query"].take() } else { json!("") };
            return Ok(list_view(command, state));
        }
        "reload" => return Ok(reload(command, state).await),
        "progress" => {
            if let Some(job) = job() {
                kit::watch(ctx, &job.signal)?;
            }
            state["screen"] = json!("job");
            state["told"] = json!(false);
            return Ok(job_view(state).unwrap_or_else(sdk::unchanged));
        }
        "info" => {
            let here = command == "installed" || state["installed"].as_array().is_some_and(|l| l.contains(&json!(entry.name.to_lowercase())));
            return info(&entry, here, state).await;
        }
        "install" => Change::Install(checked(&full_name(&entry))?.to_owned()),
        "update" => Change::Update(checked(&entry.name)?.to_owned()),
        "update-all" => Change::UpdateAll,
        "fetch" => Change::RefreshBuckets,
        "add-bucket" => Change::AddBucket(bucket(ui::text(&payload["formValues"], "bucketName"))?),
        "uninstall" => {
            let name = checked(&entry.name)?.to_owned();
            if !kit::confirm(ctx, &format!("Uninstall {name}?"), "Scoop removes the package. Its saved settings stay.", "Uninstall").await? {
                return Ok(sdk::unchanged());
            }
            Change::Uninstall(name)
        }
        "remove-bucket" => {
            let name = checked(&entry.name)?.to_owned();
            let detail = "Its packages stay installed but can no longer be updated from it.";
            if !kit::confirm(ctx, &format!("Remove the bucket {name}?"), detail, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            Change::RemoveBucket(name)
        }
        _ => return Ok(sdk::unchanged()),
    };
    start(ctx, change).await?;
    state["screen"] = json!("job");
    state["told"] = json!(false);
    Ok(job_view(state).unwrap_or_else(sdk::unchanged))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            Ok(reload(command, state).await)
        }
        "extension:search-text-changed" if matches!(ui::text(state, "screen"), "list" | "missing") => {
            let query = ui::bounded(ui::text(payload, "searchText"), 500);
            state["query"] = json!(query);
            if state["screen"] == "missing" {
                return Ok(sdk::unchanged());
            }
            if command == "search" {
                tokio::time::sleep(Duration::from_millis(250)).await;
                find(&query, state).await;
            }
            Ok(list_view(command, state))
        }
        "extension:refresh-session" if state["screen"] == "job" => Ok(job_view(state).unwrap_or_else(sdk::unchanged)),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, command, &verb, data, payload, state).await,
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_buckets_are_checked() {
        for good in ["git", "7zip", "notepad++", "python3.12", "a_b-c"] {
            assert!(is_name(good), "{good}");
        }
        for wrong in ["", "-g", "a b", "a&b", "a%PATH%", "..", "привет", "a/b", "a\"b", &"x".repeat(101)] {
            assert!(!is_name(wrong), "{wrong}");
        }
        assert!(checked("main/git").is_ok() && checked("a/b/c").is_err() && checked("/git").is_err());
        assert_eq!(bucket(" extras ").unwrap(), ["extras"]);
        assert_eq!(bucket("my https://github.com/me/my-bucket").unwrap().len(), 2);
        for wrong in ["", "a b c", "x http://h/x", "x https://u:p@h/x", "x https://h/x&calc", "x https://h/%TEMP%", "x --flag"] {
            assert!(bucket(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn both_kinds_of_search_results_are_read() {
        let fast = "'main' bucket:\n    git (2.44.0)\n    tool (1.0) --> includes 'git-lfs.exe'\n\n'extras' bucket:\n    gitkraken (9.13.0)\n";
        let found = results(fast);
        assert_eq!(found.iter().map(full_name).collect::<Vec<_>>(), ["main/git", "main/tool", "extras/gitkraken"]);
        assert_eq!((found[0].version.as_str(), found[1].note.as_str()), ("2.44.0", "git-lfs.exe"));
        let slow = "Results from local buckets...\n\nName Version Source Binaries\n---- ------- ------ --------\ngit  2.44.0  main\nlfs  3.5     main   git-lfs.exe\n\n";
        let found = results(slow);
        assert_eq!((found.len(), found[1].source.as_str(), found[1].note.as_str()), (2, "main", "git-lfs.exe"));
        assert!(results("No matches found.").is_empty() && results("").is_empty());
    }

    #[test]
    fn the_status_table_is_cut_by_its_header() {
        let text = "Scoop is out of date.\n\nName  Installed Version Latest Version Missing Dependencies Info\n----  ----------------- -------------- -------------------- ----\ngit   2.43.0            2.44.0\nnode  20                21             7zip                 Held package\n\n";
        let found = outdated(text);
        assert_eq!((found[0].version.as_str(), found[0].latest.as_str(), found[0].note.as_str()), ("2.43.0", "2.44.0", ""));
        assert_eq!(found[1].note, "Needs 7zip · Held package");
        assert!(outdated("Scoop is up to date.\nEverything is ok!").is_empty());
        assert_eq!(outdated("Name Installed Version Latest Version\n---- ----------------- --------------\nab").len(), 1);
    }

    #[test]
    fn the_export_is_read_in_all_its_forms() {
        let text = "WARN  something\n{\"buckets\":{\"Name\":\"main\",\"Source\":\"https://x.y/z\",\"Manifests\":1300,\"Updated\":{\"value\":\"/Date(1700000000000)/\"}},\"apps\":[{\"Name\":\"zoxide\",\"Version\":\"0.9\",\"Source\":\"main\",\"Updated\":\"2024-05-01T10:00:00+02:00\",\"Info\":\"\"},{\"Name\":\"Bat\",\"Info\":\"Install failed\"}]}\n";
        let (packages, buckets) = exported(text).unwrap();
        assert_eq!(packages.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Bat", "zoxide"]);
        assert_eq!((buckets[0].updated.as_str(), buckets[0].count.as_str(), packages[1].updated.as_str()), ("2023-11-14", "1300", "2024-05-01"));
        assert!(exported("").is_err() && exported("{oops").is_err());
        assert_eq!(date(&json!("вчера, в полдень")), "вчера, в полдень");
    }

    #[test]
    fn programs_are_flattened() {
        assert_eq!(flat(&json!([["bin\\a.exe", "alias"], "b.exe"]), ", "), "bin\\a.exe as alias, b.exe");
        assert_eq!(flat(&json!("one"), ", "), "one");
        assert_eq!(flat(&Value::Null, ", "), "");
    }
}
