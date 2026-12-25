//! Sourcetree: lists the repositories that are bookmarked in Sourcetree and opens them there.
//!
//! The bookmarks are read from Sourcetree's own file: an archive on macOS, XML on Windows.
use crate::{
    shared::{self, Step},
    tools::{self, Setup},
};
use plist::{Dictionary, Value as Plist};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LARGEST: u64 = 64 * 1024 * 1024;
const SHOWN: usize = 100;
/// The settings as they are when nobody changed them. They fit only macOS.
const MAC_PROGRAM: &str = "/Applications/SourceTree.app/Contents/Resources/stree";
const MAC_LIST: &str = "~/Library/Application Support/SourceTree/browser.plist";

#[derive(Clone, Debug, PartialEq)]
struct Repository {
    name: String,
    path: String,
    /// The folders it is in, from the outside.
    folders: Vec<String>,
}

// ---- Reading the bookmarks ----

/// The value an archive entry refers to.
fn follow<'a>(objects: &'a [Plist], entry: &'a Dictionary, key: &str) -> Option<&'a Plist> {
    match entry.get(key)? {
        Plist::Uid(place) => objects.get(usize::try_from(place.get()).ok()?),
        value => Some(value),
    }
}

/// `browser.plist` is a list of objects that refer to each other by number.
fn from_archive(bytes: &[u8]) -> Option<Vec<Repository>> {
    let root = Plist::from_reader(std::io::Cursor::new(bytes)).ok()?;
    let objects = root.as_dictionary()?.get("$objects")?.as_array()?;
    let text = |entry, key| follow(objects, entry, key).and_then(Plist::as_string).map(str::to_owned);
    let mut found = vec![];
    for entry in objects.iter().filter_map(Plist::as_dictionary) {
        let leaf = follow(objects, entry, "isLeaf");
        let is_leaf = leaf.is_some_and(|leaf| leaf.as_boolean().unwrap_or_else(|| leaf.as_signed_integer().unwrap_or(0) != 0));
        let (true, Some(path)) = (is_leaf, text(entry, "path")) else { continue };
        let mut folders = vec![];
        let mut above = follow(objects, entry, "parent").and_then(Plist::as_dictionary);
        // The limit ends a circle in a damaged file.
        while let Some(folder) = above.filter(|_| folders.len() < 32) {
            folders.extend(text(folder, "name").filter(|name| !name.is_empty()));
            let next = follow(objects, folder, "parent").and_then(Plist::as_dictionary);
            above = next.filter(|next| !std::ptr::eq(*next, folder));
        }
        folders.reverse();
        found.push(Repository { name: text(entry, "name").unwrap_or_default(), path, folders });
    }
    Some(found)
}

/// `bookmarks.xml` has an element for each folder and repository. Both have a name, and only
/// repositories have a path.
fn from_xml(text: &str) -> Option<Vec<Repository>> {
    let document = roxmltree::Document::parse(text.trim_start_matches('\u{feff}')).ok()?;
    let child = |node: roxmltree::Node, name: &str| {
        let found = node.children().find(|child| child.tag_name().name().eq_ignore_ascii_case(name));
        found.and_then(|child| child.text()).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
    };
    let mut found = vec![];
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        let Some(path) = child(node, "Path") else { continue };
        let mut folders: Vec<String> = node.ancestors().skip(1).filter_map(|above| child(above, "Name")).collect();
        folders.reverse();
        found.push(Repository { name: child(node, "Name").unwrap_or_default(), path, folders });
    }
    Some(found)
}

fn read(file: &Path) -> Result<Vec<Repository>, String> {
    let failed = |_| "Tezbar could not read the bookmarks of Sourcetree".to_owned();
    if std::fs::metadata(file).map_err(failed)?.len() > LARGEST {
        return Err("The bookmarks file of Sourcetree is too large".into());
    }
    let bytes = std::fs::read(file).map_err(failed)?;
    // A plist can be XML too, and then it has no bookmarks for `from_xml`.
    let xml = std::str::from_utf8(&bytes).ok().and_then(from_xml);
    let found = match xml {
        Some(found) if !found.is_empty() => Some(found),
        xml => from_archive(&bytes).or(xml),
    };
    let mut found = found.ok_or("The bookmarks file has a format that Tezbar does not know. Check its path in the extension settings.")?;
    for repository in &mut found {
        if repository.name.is_empty() {
            repository.name = repository.path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default().to_owned();
        }
    }
    let mut seen = BTreeSet::new();
    found.retain(|repository| seen.insert((repository.folders.clone(), repository.path.clone())));
    Ok(found)
}

// ---- Where things are ----

fn local(parts: &[&str]) -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    let base = tools::home();
    #[cfg(not(feature = "fixture-network"))]
    let base = dirs::data_local_dir();
    base.map(|base| parts.iter().fold(base, |path, part| path.join(part)))
}

fn list_file(payload: &Value) -> PathBuf {
    let set = shared::preference(payload, "plist");
    let usual = set.is_empty() || set == MAC_LIST;
    if cfg!(windows) && usual {
        return local(&["Atlassian", "SourceTree", "bookmarks.xml"]).unwrap_or_default();
    }
    tools::expanded(if usual { MAC_LIST } else { &set })
}

fn program(payload: &Value) -> Option<PathBuf> {
    let set = shared::preference(payload, "bin");
    if !set.is_empty() && set != MAC_PROGRAM {
        return Some(tools::expanded(&set)).filter(|path| path.is_absolute() && tools::runnable(path));
    }
    if cfg!(windows) {
        return local(&["SourceTree", "SourceTree.exe"]).filter(|path| tools::runnable(path));
    }
    // Test builds look only in their own folder.
    let usual = PathBuf::from(MAC_PROGRAM);
    let usual = Some(usual).filter(|path| cfg!(not(feature = "fixture-network")) && tools::runnable(path));
    usual.or_else(|| tools::find("stree", &tools::folders()))
}

// ---- Branches ----
//
// They are asked for after the list is on screen, because git takes a while for many repositories.

fn branches() -> MutexGuard<'static, BTreeMap<String, String>> {
    static ALL: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// "main", or "main ↑2 ↓1" when it differs from the remote branch.
async fn branch(git: &Path, folder: &str) -> String {
    let ask = |args: &'static [&'static str]| async move {
        let args: Vec<&str> = ["-C", folder].into_iter().chain(args.iter().copied()).collect();
        let output = tools::run(git, &args, Setup::default(), Duration::from_secs(5)).await.ok()?;
        output.ok.then(|| output.stdout.trim().to_owned())
    };
    let Some(name) = ask(&["rev-parse", "--abbrev-ref", "HEAD"]).await else { return String::new() };
    let counts = ask(&["rev-list", "--left-right", "--count", "@{u}...HEAD"]).await.unwrap_or_default();
    let mut counts = counts.split_whitespace();
    let (behind, ahead) = (counts.next().unwrap_or("0"), counts.next().unwrap_or("0"));
    let mut text = ui::clean_line(&name, 100);
    for (mark, count) in [("↑", ahead), ("↓", behind)] {
        if count != "0" {
            text.push_str(&format!(" {mark}{count}"));
        }
    }
    text
}

/// Finds the branches that are not known yet, then has the list drawn again.
fn ask_branches(ctx: &ExtensionContext, paths: Vec<String>) {
    let missing: Vec<String> = {
        let mut known = branches();
        // The empty text marks what is being asked, so that a redraw does not ask twice.
        let new: Vec<String> = paths.into_iter().filter(|path| !known.contains_key(path)).collect();
        known.extend(new.iter().map(|path| (path.clone(), String::new())));
        new
    };
    let Some(git) = tools::find("git", &tools::folders()).filter(|_| !missing.is_empty()) else { return };
    let session = ctx.clone();
    // Without the branches the list is still useful.
    let _ = ctx.spawn(async move {
        for some in missing.chunks(6) {
            let mut jobs = tokio::task::JoinSet::new();
            for path in some {
                let (git, path) = (git.clone(), path.clone());
                jobs.spawn(async move { (branch(&git, &path).await, path) });
            }
            while let Some(done) = jobs.join_next().await {
                if let Ok((text, path)) = done {
                    branches().insert(path, text);
                }
            }
            let _ = session.invalidate();
        }
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = session.invalidate();
    });
}

// ---- Screens ----

async fn draw(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let file = list_file(payload);
    if !file.is_file() {
        let text = "Tezbar found no bookmarks of Sourcetree. Install and start Sourcetree, or enter where its list is in the extension settings.";
        return Ok(shared::failed(state, "Is Sourcetree installed?", text));
    }
    if program(payload).is_none() {
        let text = "Tezbar found the bookmarks but not the program. Enter the path of stree (macOS, Homebrew: /opt/homebrew/bin/stree) or SourceTree.exe (Windows) in the extension settings.";
        return Ok(shared::failed(state, "The Sourcetree program is missing", text));
    }
    let list = shared::blocking(move || {
        let found = read(&file)?;
        Ok(found.into_iter().map(|repository| (Path::new(&repository.path).is_dir(), repository)).collect::<Vec<_>>())
    })
    .await;
    let list = match list {
        Ok(list) => list,
        Err(reason) => return Ok(shared::failed(state, "The bookmarks could not be read", &reason)),
    };
    let mut view = ui::View::default();
    let again = shared::steady(&mut view, "Refresh", "refresh", Value::Null);
    let query = shared::query(state);
    let fits: Vec<&(bool, Repository)> = list.iter().filter(|(_, one)| shared::matches(&query, &[&one.name, &one.path, &one.folders.join(" ")])).collect();
    if fits.is_empty() {
        let text = if list.is_empty() { "Add a repository to Sourcetree, then refresh." } else { "No repository fits your search." };
        return Ok(shared::notice(state, view, "No repositories", text, &[again], None));
    }
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    let known = branches().clone();
    for (index, (exists, one)) in fits.iter().take(SHOWN).enumerate() {
        let (group, inner) = one.folders.split_first().map_or(("Ungrouped", String::new()), |(first, rest)| (first.as_str(), rest.join(" / ")));
        let mut actions = vec![];
        if *exists {
            actions.push(shared::steady(&mut view, "Open in Sourcetree", "tree", one.path.as_str()));
            actions.push(shared::steady(&mut view, "Show in Folder", "reveal", one.path.as_str()));
            actions.push(shared::steady(&mut view, "Open With…", "push", json!({"path": one.path, "q": ""})));
        }
        actions.extend([shared::steady(&mut view, "Copy Path", "copy", one.path.as_str()), again.clone()]);
        let about = if *exists { known.get(&one.path).cloned().unwrap_or_default() } else { "Folder is missing".into() };
        let row = shared::row(&format!("{index} {}", one.path), &one.name, &inner, if *exists { "📦" } else { "❔" }, &[about], &actions);
        match sections.iter_mut().find(|(title, _)| title == group) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((group.to_owned(), vec![row])),
        }
    }
    ask_branches(ctx, fits.iter().take(SHOWN).filter(|(exists, _)| *exists).map(|(_, one)| one.path.clone()).collect());
    let sections = sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search repositories"}), sections);
    Ok(shared::finish(state, view, "Sourcetree Repositories", root))
}

/// The apps that can open the folder of a repository.
async fn draw_apps(ctx: &ExtensionContext, state: &mut Value, folder: &str) -> Value {
    let apps = match ctx.host("host.apps.list", json!({})).await {
        Ok(apps) => apps,
        Err(reason) => return shared::failed(state, "The apps could not be listed", &reason),
    };
    let query = shared::query(state);
    let mut view = ui::View::default();
    let mut rows = vec![];
    let fits = |app: &&Value| !ui::text(app, "path").is_empty() && shared::matches(&query, &[ui::text(app, "name")]);
    for app in shared::list(&apps).iter().filter(fits).take(SHOWN) {
        let action = view.action("Open Repository", "with", json!({"path": folder, "app": app["path"]}));
        rows.push(shared::row(ui::text(app, "path"), &shared::show(&app["name"]), "", "", &[], &[action]));
    }
    if rows.is_empty() {
        return shared::notice(state, view, "No apps", "No app fits your search.", &[], None);
    }
    shared::finish(state, view, "Open With", ui::node("List", json!({"searchBarPlaceholder": "Search apps"}), rows))
}

async fn open(payload: &Value, folder: &str) -> Result<(), String> {
    let program = program(payload).ok_or("Tezbar found no Sourcetree program. Check its path in the extension settings.")?;
    if !Path::new(folder).is_dir() {
        return Err("The folder of this repository no longer exists".into());
    }
    #[cfg(windows)]
    if cfg!(not(feature = "fixture-network")) {
        // Sourcetree is a window of its own that has to stay when the extension ends.
        let args = ["-f".to_owned(), folder.to_owned()];
        return shared::blocking(move || crate::detached::start(&program, &args)).await.map_err(|reason| format!("Sourcetree could not be started: {reason}"));
    }
    let args: &[&str] = if cfg!(windows) { &["-f", folder] } else { &[folder] };
    let output = tools::run(&program, args, Setup::default(), Duration::from_secs(15)).await?;
    if output.ok { Ok(()) } else { Err(format!("Sourcetree could not open the repository: {}", output.reason("no reason was given"))) }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let path = |state: &Value| shared::top(state)["path"].as_str().map(str::to_owned);
    if op == "extension:refresh-session" {
        // Only new branches ask for this, and they belong to the list of repositories.
        let listed = state["nav"].is_array() && path(state).is_none();
        return if listed { draw(ctx, payload, state).await } else { Ok(sdk::unchanged()) };
    }
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => {
            if fresh || op == "extension:run-command" {
                branches().clear();
            }
        }
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "tree" => {
                    open(payload, data.as_str().unwrap_or_default()).await?;
                    shared::hide(ctx).await;
                    return Ok(ui::hud("Opened in Sourcetree"));
                }
                "reveal" => shared::reveal(ctx, Path::new(data.as_str().unwrap_or_default())).await?,
                "with" => {
                    let reply = ctx.host("host.shell.openWithApp", json!({"path": data["path"], "appPath": data["app"]})).await?;
                    ui::checked(reply, "Tezbar could not open the repository in this app")?;
                }
                _ => {}
            }
            return Ok(sdk::unchanged());
        }
    }
    match path(state) {
        Some(folder) => Ok(draw_apps(ctx, state, &folder).await),
        None => draw(ctx, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::Uid;

    fn archive(objects: Vec<Plist>) -> Vec<u8> {
        let mut root = Dictionary::new();
        root.insert("$objects".into(), Plist::Array(objects));
        let mut out = vec![];
        Plist::Dictionary(root).to_writer_binary(&mut out).unwrap();
        out
    }

    fn entry(pairs: &[(&str, u64)]) -> Plist {
        Plist::Dictionary(pairs.iter().map(|(key, place)| ((*key).to_owned(), Plist::Uid(Uid::new(*place)))).collect())
    }

    #[test]
    fn the_archive_of_the_mac_is_read() {
        let objects = vec![
            Plist::String("$null".into()),
            entry(&[("name", 3), ("path", 4), ("isLeaf", 5), ("parent", 2)]),
            entry(&[("name", 6), ("isLeaf", 7), ("parent", 8)]),
            Plist::String("репо".into()),
            Plist::String("/code/репо".into()),
            Plist::Boolean(true),
            Plist::String("Inner".into()),
            Plist::Boolean(false),
            entry(&[("name", 9), ("isLeaf", 7), ("parent", 0)]),
            Plist::String("Work".into()),
            // Refers to itself and to nothing.
            entry(&[("name", 99), ("path", 4), ("isLeaf", 5), ("parent", 10)]),
        ];
        let found = from_archive(&archive(objects)).unwrap();
        assert_eq!(found[0], Repository { name: "репо".into(), path: "/code/репо".into(), folders: vec!["Work".into(), "Inner".into()] });
        assert_eq!((found.len(), found[1].folders.len()), (2, 0));
        assert!(from_archive(b"bplist00garbage").is_none() && from_archive(b"").is_none());
    }

    #[test]
    fn the_xml_of_windows_is_read() {
        let text = r#"<?xml version="1.0"?><ArrayOfTreeViewNode xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
            <TreeViewNode xsi:type="BookmarkFolderNode"><Level>0</Level><IsLeaf>false</IsLeaf><Name>Work</Name><Children>
              <TreeViewNode xsi:type="BookmarkNode"><Name>shop &amp; co</Name><Children /><Path>C:\code\shop</Path><RepoType>Git</RepoType></TreeViewNode>
            </Children></TreeViewNode>
            <TreeViewNode xsi:type="BookmarkNode"><Name /><Path>D:\Проект\</Path></TreeViewNode></ArrayOfTreeViewNode>"#;
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("bookmarks.xml");
        std::fs::write(&file, format!("\u{feff}{text}")).unwrap();
        let found = read(&file).unwrap();
        assert_eq!(found[0], Repository { name: "shop & co".into(), path: r"C:\code\shop".into(), folders: vec!["Work".into()] });
        assert_eq!((found[1].name.as_str(), found[1].folders.len()), ("Проект", 0));
        std::fs::write(&file, "<ArrayOfTreeViewNode/>").unwrap();
        assert_eq!(read(&file).unwrap(), []);
        std::fs::write(&file, "nothing").unwrap();
        assert!(read(&file).unwrap_err().contains("settings"));
    }
}
