//! Packages of WinGet, the package manager of Windows.
//!
//! WinGet is slow to list everything it offers, so that list is kept in a file and searched here.
//! Changes run one at a time and go on when the command is closed; see `job`.
mod parse;
mod run;

use crate::kit::{self, lock};
use crate::{job, places};
use parse::Package;
use run::Change;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STOPPING: &str = "WinGet stops, but an installer that is already open, or a WinGet that runs as administrator, goes on. The program can be left half installed.";
const STORE_PAGE: &str = "https://apps.microsoft.com/detail/9nblggh4nns1";

// ------------------------------------------------------------------ what is known

/// The state of this computer.
#[derive(Default)]
struct Known {
    installed: Vec<Package>,
    updates: Vec<Package>,
    pins: HashSet<String>,
}

/// Everything WinGet offers.
#[derive(Default)]
struct Catalog {
    at: i64,
    packages: Arc<Vec<Package>>,
}

#[derive(Default)]
struct Shelf {
    known: Option<(Instant, Arc<Known>)>,
    catalog: Catalog,
    loading: bool,
    trouble: Option<String>,
    /// Grows with every change of the catalog, so that open views know when to draw.
    turn: u64,
}

static SHELF: Mutex<Option<Shelf>> = Mutex::new(None);

fn shelf<T>(work: impl FnOnce(&mut Shelf) -> T) -> T {
    work(lock(&SHELF).get_or_insert_default())
}

async fn look(program: &Path) -> Result<Known, String> {
    let (list, updates, pins) = tokio::join!(run::ask(program, &["list"], 120), run::ask(program, &["upgrade"], 120), run::ask(program, &["pin", "list"], 60));
    let mut installed = parse::packages(&list?, true);
    let mut count: HashMap<String, usize> = HashMap::new();
    for package in &installed {
        *count.entry(package.key()).or_default() += 1;
    }
    for package in &mut installed {
        // Several versions side by side have to be told apart by their version.
        package.explicit = count.get(&package.key()).is_some_and(|n| *n > 1);
    }
    // Old versions of WinGet cannot pin.
    let pins = pins.map(|text| parse::packages(&text, false).iter().map(Package::key).collect()).unwrap_or_default();
    Ok(Known { installed, updates: parse::packages(&updates?, true).into_iter().filter(|p| !p.available.is_empty()).collect(), pins })
}

/// The state of this computer, read again unless it was read moments ago.
async fn known(program: &Path, again: bool) -> Result<Arc<Known>, String> {
    let recent = shelf(|s| s.known.as_ref().filter(|(at, _)| !again && at.elapsed() < Duration::from_secs(20)).map(|(_, known)| known.clone()));
    if let Some(known) = recent {
        return Ok(known);
    }
    let fresh = Arc::new(look(program).await?);
    shelf(|s| s.known = Some((Instant::now(), fresh.clone())));
    Ok(fresh)
}

fn catalog_file(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("catalog.json")
}

/// Uses the saved catalog, and starts reading a new one when it is missing or too old.
async fn prepare_catalog(ctx: &ExtensionContext, program: &Path, payload: &Value, again: bool) -> Result<(), String> {
    let file = catalog_file(ctx);
    if shelf(|s| s.catalog.packages.is_empty()) {
        let saved = file.clone();
        let saved: Option<(i64, Vec<Package>)> = kit::blocking(move || serde_json::from_slice(&std::fs::read(saved).ok()?).ok()).await?;
        let (at, packages) = saved.unwrap_or_default();
        shelf(|s| s.catalog = Catalog { at, packages: Arc::new(packages) });
    }
    let minutes = ui::text(&payload["preferences"], "cacheValidityMinutes").parse::<i64>().ok().filter(|m| *m > 0).unwrap_or(1440);
    let now = chrono::Utc::now().timestamp();
    let start = shelf(|s| {
        let age = now.saturating_sub(s.catalog.at);
        let old = s.catalog.packages.is_empty() || age < 0 || age / 60 >= minutes;
        // After a failure only the user starts it again, or every redraw would.
        let start = !s.loading && (again || old && s.trouble.is_none());
        s.loading |= start;
        start
    });
    if start {
        let program = program.to_owned();
        tokio::spawn(async move {
            let read = async {
                let text = run::ask(&program, &["search", "--query", ""], 180).await?;
                let packages = kit::blocking(move || parse::packages(&text, false)).await?;
                if packages.is_empty() {
                    return Err("WinGet listed no packages.".to_owned());
                }
                Ok(Catalog { at: chrono::Utc::now().timestamp(), packages: Arc::new(packages) })
            };
            let read = read.await;
            if let Ok(catalog) = &read {
                let (at, packages) = (catalog.at, catalog.packages.clone());
                // Without the file the list is only read again next time.
                let _ = kit::blocking(move || {
                    let part = file.with_extension("part");
                    std::fs::write(&part, serde_json::to_vec(&(at, &*packages)).unwrap_or_default()).and_then(|()| std::fs::rename(&part, &file))
                })
                .await;
            }
            shelf(|s| {
                (s.loading, s.turn) = (false, s.turn + 1);
                match read {
                    Ok(catalog) => (s.catalog, s.trouble) = (catalog, None),
                    Err(reason) => s.trouble = Some(reason),
                }
            });
        });
    }
    Ok(())
}

/// Draws the view again when the catalog that is being read has arrived.
fn follow_catalog(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let (loading, turn) = shelf(|s| (s.loading, s.turn));
    if !loading || state["followed"] == turn {
        return Ok(());
    }
    put(state, "followed", turn);
    let watcher = ctx.clone();
    ctx.spawn(async move {
        while shelf(|s| s.loading) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // A refresh that meets a busy session is dropped, so a few more follow.
        for _ in 0..5 {
            if watcher.invalidate().is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .map(|_| ())
}

/// Updates that WinGet offered and then refused, with the refused version.
async fn refused(ctx: &ExtensionContext) -> HashMap<String, String> {
    sdk::read_store(ctx, "refused").await.ok().and_then(|store| serde_json::from_value(store).ok()).unwrap_or_default()
}

async fn refuse(ctx: &ExtensionContext, package: &Package) -> Result<(), String> {
    let (key, version) = (package.key(), package.available.clone());
    sdk::update_store(ctx, "refused", move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        if let Some(store) = store.as_object_mut() {
            store.insert(key, json!(version));
        }
        Ok(())
    })
    .await
    .map(|_| ())
}

// ------------------------------------------------------------------ changes

async fn start_change(ctx: &ExtensionContext, program: PathBuf, change: Change, package: Package) -> Result<(), String> {
    let name = &package.name;
    let title = match &change {
        Change::Install => format!("Installing {name}"),
        Change::Version(version) => format!("Installing {name} {version}"),
        Change::Upgrade => format!("Updating {name}"),
        Change::Uninstall | Change::Force => format!("Uninstalling {name}"),
        Change::Repair => format!("Repairing {name}"),
        Change::Download => format!("Downloading {name}"),
        Change::Pin => format!("Pinning {name}"),
        Change::Unpin => format!("Unpinning {name}"),
    };
    let keeper = ctx.clone();
    job::start(ctx, &title, |job| async move {
        let result = run::perform(&program, &change, &package, &job).await;
        if result.as_ref().is_ok_and(|outcome| !outcome.applicable) {
            refuse(&keeper, &package).await?;
        }
        job.step("Reading the list of programs again.".into());
        // A failure here only means that the list is read when it is shown.
        let _ = known(&program, true).await;
        result.map(|outcome| outcome.said)
    })
    .await
}

/// One change for each package, one after the other. A failure does not stop the others.
async fn start_many(ctx: &ExtensionContext, program: PathBuf, change: Change, packages: Vec<Package>) -> Result<(), String> {
    let (doing, done) = if change == Change::Upgrade { ("Updating", "updated") } else { ("Uninstalling", "uninstalled") };
    let keeper = ctx.clone();
    job::start(ctx, &format!("{doing} {}", kit::plural(packages.len(), "program", "programs")), |job| async move {
        let (mut good, mut failed) = (0, vec![]);
        for (index, package) in packages.iter().enumerate() {
            job.step(format!("{} of {}: {}", index + 1, packages.len(), package.name));
            match run::perform(&program, &change, package, &job).await {
                Ok(outcome) if outcome.applicable => good += 1,
                Ok(outcome) => {
                    refuse(&keeper, package).await?;
                    failed.push(outcome.said);
                }
                Err(reason) => failed.push(format!("{}: {reason}", package.name)),
            }
        }
        let _ = known(&program, true).await;
        finished(good, packages.len(), done, &failed)
    })
    .await
}

fn finished(good: usize, all: usize, done: &str, failed: &[String]) -> Result<String, String> {
    if failed.is_empty() {
        return Ok(format!("{} {done}.", kit::plural(good, "program", "programs")));
    }
    Err(format!("{good} of {all} {done}. {}", failed.join(" ")))
}

/// All updates in one run of WinGet with administrator rights, so that Windows asks only once.
async fn start_elevated(ctx: &ExtensionContext, program: PathBuf, packages: Vec<Package>) -> Result<(), String> {
    job::start(ctx, &format!("Updating {}", kit::plural(packages.len(), "program", "programs")), |job| async move {
        job.step("Windows asks for your permission. WinGet then works in the background.".into());
        let args = ["upgrade", "--all", "--silent", "--disable-interactivity", "--accept-source-agreements", "--accept-package-agreements"];
        run::elevate(&program, &args.map(str::to_owned)).await?;
        // The elevated program cannot tell what it did, so the list of updates does.
        let left = &known(&program, true).await?.updates;
        let failed: Vec<String> = packages.iter().filter(|p| left.iter().any(|l| l.key() == p.key())).map(|p| format!("{}: not updated.", p.name)).collect();
        finished(packages.len() - failed.len(), packages.len(), "updated", &failed)
    })
    .await
}

fn names(packages: &[Package]) -> String {
    let mut text = packages.iter().take(12).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
    if packages.len() > 12 {
        text.push_str(&format!(" and {} more", packages.len() - 12));
    }
    text
}

/// The updates that a common update takes: neither refused before nor to be named one by one.
fn common_updates(known: &Known, refused: &HashMap<String, String>) -> Vec<Package> {
    known.updates.iter().filter(|p| !p.explicit && !known.pins.contains(&p.key()) && refused.get(&p.key()) != Some(&p.available)).cloned().collect()
}

/// Asks, then updates everything. `None` when the user said no.
async fn upgrade_all(ctx: &ExtensionContext, program: PathBuf, packages: Vec<Package>, elevated: bool) -> Result<Option<usize>, String> {
    let title = format!("Update {}?", kit::plural(packages.len(), "program", "programs"));
    let rights = if elevated { " WinGet runs as administrator." } else { "" };
    if !kit::confirm(ctx, &title, &format!("{}.{rights} Open programs may be closed.", names(&packages)), "Update All").await? {
        return Ok(None);
    }
    let count = packages.len();
    if elevated {
        start_elevated(ctx, program, packages).await?;
    } else {
        start_many(ctx, program, Change::Upgrade, packages).await?;
    }
    Ok(Some(count))
}

async fn upgrade_all_command(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let program = run::program(ui::text(&payload["preferences"], "wingetPath")).ok_or("WinGet was not found. Install App Installer from the Microsoft Store.")?;
    if job::running() {
        return Err("Another change is not finished yet. Try again after it.".into());
    }
    let packages = common_updates(&*known(&program, true).await?, &refused(ctx).await);
    if packages.is_empty() {
        return Ok(sdk::no_view("Everything is up to date"));
    }
    let elevated = payload["preferences"]["elevateUpgradeAll"] == true;
    Ok(match upgrade_all(ctx, program, packages, elevated).await? {
        Some(count) => sdk::no_view(&format!("Updating {} in the background. A notification tells when it is done.", kit::plural(count, "program", "programs"))),
        None => sdk::no_view("Nothing was updated"),
    })
}

/// WinGet itself, Tezbar and what is pinned stay when everything is uninstalled.
fn removable(package: &Package, known: &Known) -> bool {
    let id = package.id.to_lowercase();
    !id.contains("tezbar") && id != "microsoft.appinstaller" && id != "microsoft.winget" && !known.pins.contains(&package.key())
}

// ------------------------------------------------------------------ screens

fn put(state: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(state) = state.as_object_mut() {
        state.insert(key.into(), value.into());
    }
}

fn missing(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [
        view.action("Open Microsoft Store", "open", STORE_PAGE),
        view.action("Open Settings", "settings", Value::Null),
        view.action("Try Again", "refresh", Value::Null),
    ];
    let text = "Install App Installer from the Microsoft Store. If you have WinGet, write its full path in the extension settings.";
    put(state, "screen", "missing");
    view.finish(state, "WinGet", kit::list("", vec![kit::nothing("WinGet was not found", text, &actions)]))
}

/// Where a package stands on this computer.
#[derive(Clone, Copy, PartialEq)]
enum Standing {
    Update,
    Here,
    Offered,
}

fn package_row(view: &mut View, package: &Package, standing: Standing, pinned: bool, common: &[String]) -> Value {
    let data = |change: &str| json!({"change": change, "package": package});
    let mut actions = vec![];
    match standing {
        Standing::Update => actions.push(view.action("Update", "change", data("upgrade"))),
        Standing::Offered => actions.push(view.action("Install", "change", data("install"))),
        Standing::Here => {}
    }
    actions.push(view.action("Show Details", "details", json!({"package": package, "here": standing != Standing::Offered})));
    actions.push(view.action("Install Another Version", "versions", json!(package)));
    if standing == Standing::Offered {
        actions.push(view.action("Download Installer", "change", data("download")));
    } else {
        actions.push(view.action("Uninstall", "change", data("uninstall")));
        actions.push(if pinned { view.action("Unpin", "change", data("unpin")) } else { view.action("Pin to Prevent Updates", "change", data("pin")) });
        actions.push(view.action("Repair", "change", data("repair")));
    }
    for (title, text) in [("Copy Package ID", &package.id), ("Copy Package Name", &package.name), ("Copy Version", &package.version)] {
        actions.push(view.action(title, "copy", text.as_str()));
    }
    actions.extend(common.iter().cloned());
    let version = if standing == Standing::Update { format!("{} → {}", package.version, package.available) } else { package.version.clone() };
    let icon = match standing {
        Standing::Update => "ArrowUp",
        Standing::Here => "CheckmarkCircle",
        Standing::Offered => "Download",
    };
    let store = if package.source == "msstore" { "Store" } else { "" };
    let notes = [if pinned { "Pinned" } else { "" }, store, &version];
    kit::row(&format!("{}/{}", package.key(), package.version), &package.name, &package.id, icon, &notes, actions)
}

async fn list(ctx: &ExtensionContext, command: &str, program: &Path, state: &mut Value, again: bool) -> Value {
    let query = ui::text(state, "query").to_owned();
    let everything = state["everything"] == true;
    let (found, refused) = tokio::join!(known(program, again), refused(ctx));
    let (catalog, loading, trouble, turn) = shelf(|s| (s.catalog.packages.clone(), s.loading, s.trouble.clone(), s.turn));
    let mut view = View::default();
    let mut common = vec![];
    if job::running() {
        common.push(view.action("Show Running Change", "progress", Value::Null));
    }
    let empty = Arc::new(Known::default());
    let known = found.as_ref().unwrap_or(&empty);
    let is_refused = |p: &Package| refused.get(&p.key()) == Some(&p.available);
    let hidden = known.updates.iter().filter(|p| is_refused(p)).count();
    let updates: Vec<&Package> = known.updates.iter().filter(|p| everything || !is_refused(p)).collect();
    match command {
        "upgradable" => {
            let all = common_updates(known, &refused).len();
            if all > 0 {
                common.push(view.action(&format!("Update All ({all})"), "upgrade-all", false));
                common.push(view.action(&format!("Update All as Administrator ({all})"), "upgrade-all", true));
            }
            if hidden > 0 {
                let title = if everything { "Hide Refused Updates".to_owned() } else { format!("Show Refused Updates ({hidden})") };
                common.push(view.action(&title, "everything", !everything));
            }
        }
        "installed" => common.push(view.action("Uninstall All Shown", "uninstall-all", Value::Null)),
        _ => {
            common.push(view.action("Update Package Index", "index", Value::Null));
            common.push(view.action("Delete Package Index", "clean", Value::Null));
        }
    }
    common.push(view.action("Refresh", "refresh", Value::Null));
    let pinned = |p: &Package| known.pins.contains(&p.key());
    let newer: HashSet<String> = updates.iter().map(|p| p.key()).collect();
    let here: HashSet<String> = known.installed.iter().map(Package::key).collect();
    let parts: Vec<(&str, Standing, Vec<&Package>)> = match command {
        "upgradable" => vec![("Updates", Standing::Update, parse::ranked(updates.into_iter(), &query))],
        "installed" => vec![("Installed", Standing::Here, parse::ranked(known.installed.iter(), &query))],
        _ => vec![
            ("Updates", Standing::Update, parse::ranked(updates.into_iter(), &query)),
            ("Installed", Standing::Here, parse::ranked(known.installed.iter().filter(|p| !newer.contains(&p.key())), &query)),
            ("Available", Standing::Offered, parse::ranked(catalog.iter().filter(|p| !here.contains(&p.key())), &query)),
        ],
    };
    let mut sections = vec![];
    let part = if command == "search" { kit::PAGE / 2 } else { kit::PAGE };
    for (title, standing, packages) in &parts {
        let rows: Vec<Value> = packages.iter().take(part).map(|p| package_row(&mut view, p, *standing, pinned(p), &common)).collect();
        if !rows.is_empty() {
            let head = if packages.len() > part { format!("{title} · first {part} of {}", packages.len()) } else { format!("{title} · {}", packages.len()) };
            sections.push(ui::section(&head, rows));
        }
    }
    let trouble = trouble.filter(|_| command == "search");
    let notice = trouble.clone().or(found.as_ref().err().cloned()).filter(|_| !sections.is_empty());
    let problem = found.as_ref().err().cloned().or(trouble);
    if sections.is_empty() || (command != "search" && found.is_err()) {
        sections = vec![match problem {
            Some(reason) => kit::nothing("The programs cannot be shown", &reason, &common),
            None if loading && command == "search" => kit::nothing("Reading the package index", "WinGet lists all its packages. The first time this takes up to a minute.", &common),
            None if !query.trim().is_empty() => kit::nothing("Nothing found", "Try a part of the name or of the package ID.", &common),
            None if command == "upgradable" && hidden > 0 => kit::nothing("Everything is up to date", "WinGet refused some updates, and they are hidden until their next version.", &common),
            None if command == "upgradable" => kit::nothing("Everything is up to date", "No program that WinGet knows has an update.", &common),
            None => kit::nothing("No packages", "WinGet knows none of the installed programs.", &common),
        }];
    }
    let title = match command {
        "upgradable" => "Updates",
        "installed" => "Installed Programs",
        _ => "Search Packages",
    };
    let mut root = kit::list("Search by name or package ID", sections);
    kit::set(&mut root, "isLoading", loading && command == "search");
    put(state, "screen", "list");
    put(state, "turn", turn);
    let reply = view.finish(state, title, root);
    match notice {
        Some(reason) => kit::with_notice(reply, &format!("Some packages are missing. {reason}"), false),
        None => reply,
    }
}

async fn details(program: &Path, package: &Package, here: bool, state: &mut Value) -> CoreResult {
    let mut args = vec!["show"];
    args.extend(run::target(package));
    let text = run::ask(program, &args, 40).await?;
    let found = parse::details(&text);
    if found.is_empty() {
        return Err("WinGet has no description of this package.".into());
    }
    let mut view = View::default();
    let data = |change: &str| json!({"change": change, "package": package});
    let mut actions = vec![if here { view.action("Uninstall", "change", data("uninstall")) } else { view.action("Install", "change", data("install")) }];
    if here {
        actions.push(view.action("Uninstall by Force", "change", data("force")));
    }
    for (label, value) in found.iter().filter(|(_, value)| value.starts_with("http") && !value.contains('\n')).take(8) {
        actions.push(view.action(&format!("Open {}", ui::clean_line(label, 60)), "open", value.as_str()));
    }
    for (title, verb) in [("Copy Install Command", "install"), ("Copy Upgrade Command", "upgrade"), ("Copy Uninstall Command", "uninstall")] {
        actions.push(view.action(title, "copy", format!("winget {verb} --exact --id {}", package.id)));
    }
    let mut markdown = format!("# {}\n", ui::escape_markdown(&package.name));
    let mut facts = vec![("ID", package.id.clone())];
    for (label, value) in &found {
        if value.contains('\n') || value.chars().count() > 120 {
            let lines = ui::escape_markdown(&ui::bounded(value, 20_000)).replace('\n', "  \n");
            markdown.push_str(&format!("\n## {}\n\n{lines}\n", ui::escape_markdown(label)));
        } else {
            facts.push((label.as_str(), value.clone()));
        }
    }
    let mut root = kit::with_facts(kit::detail(&markdown, &actions), &facts);
    kit::back(&mut view, &mut root);
    put(state, "screen", "details");
    Ok(view.finish(state, &package.name, root))
}

async fn versions(program: &Path, package: &Package, state: &mut Value) -> CoreResult {
    let mut args = vec!["show"];
    args.extend(run::target(package));
    args.push("--versions");
    let all = parse::versions(&run::ask(program, &args, 40).await?);
    if all.is_empty() {
        return Err("WinGet lists no other versions of this package.".into());
    }
    put(state, "versions", json!({"package": package, "all": all}));
    Ok(version_list(state, ""))
}

fn version_list(state: &mut Value, query: &str) -> Value {
    let package: Package = serde_json::from_value(state["versions"]["package"].clone()).unwrap_or_default();
    let all: Vec<String> = serde_json::from_value(state["versions"]["all"].clone()).unwrap_or_default();
    let mut view = View::default();
    let fits: Vec<&String> = all.iter().filter(|v| kit::matches(query, v)).collect();
    let mut rows: Vec<Value> = fits.iter().take(kit::PAGE).enumerate().map(|(index, version)| {
        let install = json!({"change": "version", "version": version, "package": package});
        let actions = vec![view.action("Install and Pin Version", "change", install), view.action("Copy Version", "copy", version.as_str())];
        let mark = if package.version == **version { "Shown in List" } else { "" };
        kit::row(&format!("v{index}"), version, "", "Download", &[mark], actions)
    }).collect();
    if rows.is_empty() {
        rows.push(kit::nothing("Nothing found", "Type a part of a version.", &[]));
    }
    let mut root = kit::list("Search versions", vec![ui::section(&format!("{} · {}", package.name, kit::plural(all.len(), "version", "versions")), rows)]);
    kit::back(&mut view, &mut root);
    put(state, "screen", "versions");
    view.finish(state, "Install Another Version", root)
}

fn export_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Export", "export", Value::Null);
    let mut folder = kit::field("Form.TextField", "folder", "Folder", "~/Desktop", "~/Desktop");
    kit::set(&mut folder, "required", true);
    let fields = vec![
        folder,
        kit::field("Form.TextField", "fileName", "File name", "winget-packages.json", "winget-packages.json"),
        kit::checkbox("includeVersions", "Include versions", false),
        kit::note("With versions, an import installs exactly the versions you have now."),
    ];
    put(state, "screen", "form");
    view.finish(state, "Export Packages", kit::form(fields, &[submit]))
}

/// The number of packages in a file that WinGet exported.
fn exported(bytes: &[u8]) -> Option<usize> {
    let text = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let data: Value = serde_json::from_slice(text).ok()?;
    Some(data["Sources"].as_array()?.iter().filter_map(|source| source["Packages"].as_array()).map(Vec::len).sum())
}

async fn export(program: &Path, form: &Value, state: &mut Value) -> CoreResult {
    let folder = places::expand(ui::text(form, "folder"));
    let typed = ui::text(form, "fileName").trim();
    let mut name = if typed.is_empty() { "winget-packages.json".to_owned() } else { typed.to_owned() };
    if !name.to_lowercase().ends_with(".json") {
        name.push_str(".json");
    }
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("Type the full path of a folder that exists.".into());
    }
    if name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || name.chars().any(char::is_control) {
        return Err("A file name cannot have any of these: / \\ : * ? \" < > |".into());
    }
    let path = folder.join(name);
    if path.exists() {
        return Err("This file already exists. Choose another name.".into());
    }
    let target = path.display().to_string();
    let mut args = vec!["export", "--output", &target];
    if form["includeVersions"] == true {
        args.push("--include-versions");
    }
    let asked = run::ask(program, &args, 150).await;
    // WinGet reports programs it does not know as an error although it wrote the file.
    let count = std::fs::read(&path).ok().and_then(|bytes| exported(&bytes));
    let count = count.ok_or_else(|| asked.err().unwrap_or_else(|| "WinGet wrote no file.".into()))?;
    let mut view = View::default();
    let actions = [
        view.action("Show in Explorer", "reveal", target.as_str()),
        view.action("Copy Path", "copy", target.as_str()),
        view.action("Export Again", "refresh", Value::Null),
    ];
    let text = format!("# {} exported\n\n{}", kit::plural(count, "package", "packages"), ui::escape_markdown(&target));
    put(state, "screen", "exported");
    Ok(kit::with_notice(view.finish(state, "Export Packages", kit::detail(&text, &actions)), "The packages are exported", true))
}

fn import_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.submit("Import", "import", Value::Null)];
    if job::running() {
        actions.push(view.action("Show Running Change", "progress", Value::Null));
    }
    let fields = vec![
        ui::node("Form.FilePicker", json!({"id": "inputFile", "title": "Package file", "allowMultipleSelection": false, "required": true}), vec![]),
        kit::checkbox("ignoreUnavailable", "Skip packages that are no longer offered", false),
        kit::checkbox("ignoreVersions", "Install the latest versions, not the ones in the file", false),
        kit::checkbox("noUpgrade", "Leave installed programs alone, even with an update", false),
    ];
    put(state, "screen", "form");
    view.finish(state, "Import Packages", kit::form(fields, &actions))
}

/// `None` when the user said no.
async fn import(ctx: &ExtensionContext, program: PathBuf, form: &Value) -> Result<Option<()>, String> {
    let typed = form["inputFile"].as_str().or_else(|| form["inputFile"][0].as_str()).unwrap_or_default();
    let path = places::expand(typed);
    let small = path.metadata().is_ok_and(|m| m.is_file() && m.len() < 32 * 1024 * 1024);
    let bytes = if small { std::fs::read(&path).ok() } else { None }.ok_or("Choose a file that WinGet exported.")?;
    let count = exported(&bytes).filter(|n| *n > 0).ok_or("This file has no list of WinGet packages.")?;
    let detail = "WinGet installs each of them that this computer lacks. Import only files you trust.";
    if !kit::confirm(ctx, &format!("Import {}?", kit::plural(count, "package", "packages")), detail, "Import").await? {
        return Ok(None);
    }
    let mut args = vec!["import".to_owned(), "--import-file".into(), path.display().to_string()];
    for (key, option) in [("ignoreUnavailable", "--ignore-unavailable"), ("ignoreVersions", "--ignore-versions"), ("noUpgrade", "--no-upgrade")] {
        if form[key] == true {
            args.push(option.into());
        }
    }
    args.extend(["--disable-interactivity", "--accept-source-agreements", "--accept-package-agreements"].map(str::to_owned));
    job::start(ctx, &format!("Importing {}", kit::plural(count, "package", "packages")), |job| async move {
        let done = crate::process::Call::new(&program, &args).seconds(4 * 3600).tail(&job.tail).run().await?;
        let _ = known(&program, true).await;
        match run::judge(done.code, &done.text()) {
            run::Verdict::Done | run::Verdict::Nothing(_) | run::Verdict::NotApplicable => Ok("Every package in the file is installed.".into()),
            run::Verdict::Failed(reason) => Err(format!("Not every package was installed. {reason}")),
            _ => Err("Not every package was installed. Some of them need administrator rights or a restart.".into()),
        }
    })
    .await?;
    Ok(Some(()))
}

async fn open(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value, again: bool) -> CoreResult {
    let Some(program) = run::program(ui::text(&payload["preferences"], "wingetPath")) else { return Ok(missing(state)) };
    match command {
        "export" => return Ok(export_form(state)),
        "import" => return Ok(import_form(state)),
        "search" => {
            if again {
                shelf(|s| s.trouble = None);
            }
            prepare_catalog(ctx, &program, payload, false).await?;
            follow_catalog(ctx, state)?;
        }
        _ => {}
    }
    Ok(list(ctx, command, &program, state, again).await)
}

fn change_named(data: &Value) -> Option<Change> {
    Some(match ui::text(data, "change") {
        "install" => Change::Install,
        "version" => Change::Version(Some(ui::text(data, "version")).filter(|v| !v.is_empty() && !v.starts_with('-'))?.to_owned()),
        "upgrade" => Change::Upgrade,
        "uninstall" => Change::Uninstall,
        "force" => Change::Force,
        "repair" => Change::Repair,
        "download" => Change::Download,
        "pin" => Change::Pin,
        "unpin" => Change::Unpin,
        _ => return None,
    })
}

async fn act(ctx: &ExtensionContext, command: &str, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let text = data.as_str().unwrap_or_default();
    match verb {
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Copied").await,
        "reveal" => return kit::reveal(ctx, text).await,
        "settings" => return kit::open_settings(ctx).await,
        "refresh" => return open(ctx, command, payload, state, true).await,
        "back" | "reload" => {
            put(state, "query", "");
            return open(ctx, command, payload, state, false).await;
        }
        "progress" => return job::show(ctx, state),
        "cancel-job" => return job::cancel(ctx, state, STOPPING).await,
        "everything" => {
            put(state, "everything", data);
            return open(ctx, command, payload, state, false).await;
        }
        _ => {}
    }
    let program = run::program(ui::text(&payload["preferences"], "wingetPath")).ok_or("WinGet was not found")?;
    match verb {
        "index" => {
            prepare_catalog(ctx, &program, payload, true).await?;
            follow_catalog(ctx, state)?;
            return Ok(kit::with_notice(list(ctx, command, &program, state, false).await, "Reading the package index", true));
        }
        "clean" => {
            let file = catalog_file(ctx);
            let gone = kit::blocking(move || std::fs::remove_file(&file).is_ok() || !file.exists()).await?;
            if !gone {
                return Err("The package index could not be deleted.".into());
            }
            shelf(|s| (s.catalog, s.turn) = (Catalog::default(), s.turn + 1));
            return Ok(kit::with_notice(list(ctx, command, &program, state, false).await, "The package index is deleted", true));
        }
        "details" => {
            let package: Package = serde_json::from_value(data["package"].clone()).unwrap_or_default();
            return details(&program, &package, data["here"] == true, state).await;
        }
        "versions" => {
            let package: Package = serde_json::from_value(data.clone()).unwrap_or_default();
            return versions(&program, &package, state).await;
        }
        "export" => return export(&program, &payload["formValues"], state).await,
        "import" => {
            if import(ctx, program, &payload["formValues"]).await?.is_none() {
                return Ok(sdk::unchanged());
            }
        }
        "upgrade-all" => {
            let packages = common_updates(&*known(&program, false).await?, &refused(ctx).await);
            if packages.is_empty() {
                return Err("There is nothing to update.".into());
            }
            if upgrade_all(ctx, program, packages, data == true).await?.is_none() {
                return Ok(sdk::unchanged());
            }
        }
        "uninstall-all" => {
            let known = known(&program, false).await?;
            let shown = parse::ranked(known.installed.iter(), ui::text(state, "query"));
            let packages: Vec<Package> = shown.into_iter().filter(|p| removable(p, &known)).cloned().collect();
            if packages.is_empty() {
                return Err("None of the programs shown can be uninstalled together.".into());
            }
            let title = format!("Uninstall {}?", kit::plural(packages.len(), "program", "programs"));
            let detail = format!("{}. This cannot be undone. WinGet, Tezbar and pinned programs stay.", names(&packages));
            if !kit::confirm(ctx, &title, &detail, "Uninstall All").await? {
                return Ok(sdk::unchanged());
            }
            start_many(ctx, program, Change::Uninstall, packages).await?;
        }
        "change" => {
            let (Some(change), Ok(package)) = (change_named(&data), serde_json::from_value::<Package>(data["package"].clone())) else {
                return Ok(sdk::unchanged());
            };
            if matches!(change, Change::Uninstall | Change::Force) {
                let detail = if change == Change::Force { "Changed files of the program are deleted too." } else { "The program is removed from this computer." };
                if !kit::confirm(ctx, &format!("Uninstall {}?", package.name), detail, "Uninstall").await? {
                    return Ok(sdk::unchanged());
                }
            }
            start_change(ctx, program, change, package).await?;
        }
        _ => return Ok(sdk::unchanged()),
    }
    job::show(ctx, state)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" if command == "upgrade-all" => upgrade_all_command(ctx, payload).await,
        "extension:run-command" => {
            *state = json!({});
            open(ctx, command, payload, state, true).await
        }
        "extension:search-text-changed" => {
            let query = ui::bounded(ui::text(payload, "searchText"), 200);
            match ui::text(state, "screen") {
                "list" => {
                    put(state, "query", query);
                    open(ctx, command, payload, state, false).await
                }
                "versions" => Ok(version_list(state, &query)),
                _ => Ok(sdk::unchanged()),
            }
        }
        "extension:refresh-session" => match ui::text(state, "screen") {
            "job" => job::refresh(state),
            "list" if command == "search" && state["turn"] != shelf(|s| s.turn) => open(ctx, command, payload, state, false).await,
            _ => Ok(sdk::unchanged()),
        },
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

    fn package(id: &str, available: &str) -> Package {
        Package { name: id.into(), id: id.into(), version: "1".into(), available: available.into(), source: "winget".into(), explicit: false }
    }

    #[test]
    fn a_common_update_leaves_out_what_it_must() {
        let named = Package { explicit: true, ..package("Named", "2") };
        let known = Known { installed: vec![], updates: vec![package("A", "2"), package("Old", "2"), named, package("Pinned", "2")], pins: ["winget/pinned".to_owned()].into() };
        let ids = |refused: &[(&str, &str)]| {
            let refused = refused.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            common_updates(&known, &refused).into_iter().map(|p| p.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(&[("winget/old", "2")]), ["A"]);
        // A newer version than the refused one is offered again.
        assert_eq!(ids(&[("winget/old", "1.5")]), ["A", "Old"]);
        for (id, free) in [("A", true), ("Microsoft.AppInstaller", false), ("Example.Tezbar", false), ("Pinned", false)] {
            assert_eq!(removable(&package(id, ""), &known), free, "{id}");
        }
    }

    #[test]
    fn exported_files_are_counted() {
        assert_eq!(exported(b"\xef\xbb\xbf{\"Sources\":[{\"Packages\":[{},{}]},{\"Packages\":[{}]},{}]}"), Some(3));
        assert_eq!((exported(b"{}"), exported(b""), exported(b"[1]")), (None, None, None));
        assert_eq!(finished(1, 2, "updated", &["B: x".into()]), Err("1 of 2 updated. B: x".into()));
    }
}
