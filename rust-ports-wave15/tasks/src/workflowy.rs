//! Workflowy: search a local copy of the outline, capture items, browse places and tags.
//!
//! The service has no search, only an export of everything that may be asked for once a minute.
//! So the outline is kept in a file and fetched again when it is older than the setting says.
use crate::kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View};
use chrono::Utc;
use regex::Regex;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::SystemTime,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://workflowy.com";
const KEY_PAGE: &str = "https://workflowy.com/api-key/";
const BOOKMARKS: &str = "bookmarks";
const SYSTEM: [&str; 4] = ["inbox", "today", "tomorrow", "next_week"];

struct Workflowy {
    key: String,
    stale_minutes: i64,
    position: &'static str,
    capture_to: String,
    capture_type: &'static str,
    view_from: String,
    web: bool,
    command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Node {
    id: String,
    name: String,
    note: String,
    parent: String,
    done: bool,
    order: i64,
    updated: i64,
}

/// A shortcut of the account, or a system place such as the inbox.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Place {
    name: String,
    node: String,
    system: bool,
    label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Outline {
    owner: String,
    synced: i64,
    nodes: Vec<Node>,
    places: Vec<Place>,
}

/// Where an item can go: a value for a dropdown, a title and what the service is told.
#[derive(Debug, Clone, PartialEq)]
struct Destination {
    value: String,
    title: String,
    target: String,
}

fn is_uuid(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split('-').collect();
    parts.len() == 5 && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Names are HTML: formatted text, mentions and links.
fn plain(raw: &Value) -> String {
    kit::plain(raw.as_str().unwrap_or_default())
}

/// The nodes of an export: one flat list with parents, or a tree with short field names.
fn flatten(export: &[Value]) -> Vec<Node> {
    let mut nodes = vec![];
    let mut waiting: Vec<(&Value, String)> = export.iter().rev().map(|n| (n, String::new())).collect();
    while let Some((raw, above)) = waiting.pop() {
        let first = |names: [&str; 2]| names.into_iter().map(|name| &raw[name]).find(|v| !v.is_null()).unwrap_or(&Value::Null);
        let key = id(&raw["id"]);
        if key.is_empty() {
            continue;
        }
        let number = |value: &Value| value.as_f64().map_or(0, |n| n as i64);
        let parent = id(&raw["parent_id"]);
        let finished = first(["completedAt", "cp"]);
        for list in ["ch", "children"] {
            waiting.extend(array(&raw[list]).iter().rev().map(|child| (child, key.clone())));
        }
        nodes.push(Node {
            name: plain(first(["name", "nm"])),
            note: plain(first(["note", "no"])),
            parent: if parent.is_empty() { above } else { parent },
            done: raw["completed"] == true || number(finished) > 0,
            order: number(first(["priority", "pr"])),
            updated: number(first(["modifiedAt", "lm"])).max(number(first(["createdAt", "ct"]))),
            id: key,
        });
    }
    nodes
}

fn places(targets: &Value) -> Vec<Place> {
    let mut places: Vec<Place> = array(&targets["targets"])
        .iter()
        .filter_map(|raw| {
            let first = |names: &[&str]| names.iter().map(|name| plain(&raw[*name])).map(|s| kit::short(&s)).find(|s| !s.is_empty()).unwrap_or_default();
            let name = first(&["key", "name", "shortcut", "target"]);
            let label = first(&["label", "title", "display_name", "displayName", "name"]);
            let node = ["node_id", "nodeId", "id", "uuid"].iter().find_map(|k| raw[*k].as_str().filter(|s| is_uuid(s)));
            let system = raw["type"] == "system" || raw["is_system"] == true || raw["isSystem"] == true || SYSTEM.contains(&name.to_lowercase().as_str());
            (!name.is_empty()).then(|| Place { label: if label.is_empty() || label == name { kit::title_case(&name) } else { label }, node: node.unwrap_or_default().to_owned(), system, name })
        })
        .collect();
    for name in SYSTEM {
        if !places.iter().any(|p| p.name == name) {
            places.push(Place { name: name.into(), system: true, label: kit::title_case(name), ..Place::default() });
        }
    }
    places.sort_by_cached_key(|p| (!p.system, SYSTEM.iter().position(|s| *s == p.name), p.label.to_lowercase()));
    places
}

/// `#tags` and `@mentions`, in lower case, each once.
fn tags(raw: &str) -> Vec<String> {
    static TAGS: OnceLock<Regex> = OnceLock::new();
    if !raw.contains(['#', '@']) {
        return vec![];
    }
    let pattern = TAGS.get_or_init(|| Regex::new(r"(?:^|[^\w&/#@])([#@][\w-]+)").expect("constant pattern"));
    let mut seen = HashSet::new();
    pattern.captures_iter(raw).map(|m| m[1].to_lowercase()).filter(|tag| seen.insert(tag.clone())).collect()
}

fn tags_of(node: &Node) -> Vec<String> {
    let mut all = tags(&node.name);
    for tag in tags(&node.note) {
        if !all.contains(&tag) {
            all.push(tag);
        }
    }
    all
}

/// Tags that match what was typed, with or without the sign; the best match first.
fn matching_tags(nodes: &[Node], query: &str) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for tag in nodes.iter().flat_map(tags_of) {
        *counts.entry(tag).or_default() += 1;
    }
    let query = query.trim().to_lowercase();
    let rank = |tag: &str| {
        let bare = &tag[1..];
        match () {
            () if tag == query || bare == query => Some(0),
            () if tag.starts_with(&query) || bare.starts_with(&query) => Some(1),
            () if tag.contains(&query) => Some(2),
            () => None,
        }
    };
    let mut found: Vec<(usize, String, usize)> = counts.into_iter().filter_map(|(tag, count)| Some((if query.is_empty() { 0 } else { rank(&tag)? }, tag, count))).collect();
    // `#` before `@`, which is also their order as characters.
    found.sort_by(|a, b| (a.0, b.2, &a.1).cmp(&(b.0, a.2, &b.1)));
    found.into_iter().map(|(_, tag, count)| (tag, count)).collect()
}

impl Outline {
    /// The nodes with every typed word. Those with all words in the name come first, then the
    /// last changed ones.
    fn search(&self, query: &str, only_open: bool) -> Vec<&Node> {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let mut found: Vec<(bool, &Node)> = self
            .nodes
            .iter()
            .filter(|n| !(only_open && n.done))
            .filter_map(|node| {
                let name = node.name.to_lowercase();
                let named = words.iter().all(|w| name.contains(w));
                let noted = named || !node.note.is_empty() && {
                    let note = node.note.to_lowercase();
                    words.iter().all(|w| name.contains(w) || note.contains(w))
                };
                noted.then_some((!named, node))
            })
            .collect();
        found.sort_by_key(|(noted, node)| (*noted, std::cmp::Reverse(node.updated)));
        found.into_iter().take(kit::ROWS).map(|(_, node)| node).collect()
    }

    /// Rows for the screen, each with the names above it.
    fn rows(&self, nodes: &[&Node]) -> Value {
        let index: HashMap<&str, &Node> = self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let row = |node: &&Node| {
            let mut above = vec![];
            let mut parent = index.get(node.parent.as_str());
            // Data in a circle must not hang the search.
            while let Some(node) = parent.filter(|_| above.len() < 50) {
                above.push(kit::short(&node.name));
                parent = index.get(node.parent.as_str());
            }
            above.reverse();
            json!({"id": node.id, "name": kit::short(&node.name), "note": kit::short(&node.note), "path": above.join(" > "), "done": node.done})
        };
        nodes.iter().map(row).collect()
    }

    fn children(&self, parent: &str) -> Vec<&Node> {
        let mut children: Vec<&Node> = self.nodes.iter().filter(|n| n.parent == parent).collect();
        children.sort_by_key(|n| n.order);
        children
    }

    fn preview(&self, node: &str) -> String {
        if node.is_empty() {
            return String::new();
        }
        self.children(node).iter().take(3).map(|n| ui::clean_line(&n.name, 40)).collect::<Vec<_>>().join(" \u{2022} ")
    }
}

type Kept = (PathBuf, SystemTime, u64, Arc<Outline>);

/// The saved outline. It stays in memory while the file does not change.
fn read_file(file: &Path) -> Option<Arc<Outline>> {
    static MEMORY: Mutex<Option<Kept>> = Mutex::new(None);
    let about = fs::metadata(file).ok()?;
    let (changed, size) = (about.modified().ok()?, about.len());
    let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, _, _, outline)) = memory.as_ref().filter(|(path, at, len, _)| path == file && *at == changed && *len == size) {
        return Some(outline.clone());
    }
    let outline: Arc<Outline> = Arc::new(serde_json::from_slice(&fs::read(file).ok()?).ok()?);
    *memory = Some((file.to_owned(), changed, size, outline.clone()));
    Some(outline)
}

fn write_file(file: &Path, outline: &Outline) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        let dir = file.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let mut new = tempfile::NamedTempFile::new_in(dir)?;
        new.write_all(&serde_json::to_vec(outline)?)?;
        new.persist(file)?;
        Ok(())
    };
    write().map_err(|_| "Could not save the copy of your outline".into())
}

fn options(places: &[Place], bookmarks: &Value) -> Vec<Destination> {
    let system = |name: &str, title: &str| Destination { value: format!("system:{name}"), title: title.into(), target: name.into() };
    let mut all = vec![system("inbox", "Inbox"), system("today", "Today")];
    all.extend(places.iter().filter(|p| !["inbox", "today"].contains(&p.name.as_str())).map(|p| Destination {
        value: format!("shortcut:{}", p.name),
        title: p.label.clone(),
        target: if p.node.is_empty() { p.name.clone() } else { p.node.clone() },
    }));
    all.extend(bookmarks.as_object().into_iter().flatten().map(|(name, saved)| Destination { value: format!("bookmark:{name}"), title: name.clone(), target: text(saved, "id").to_owned() }));
    all
}

/// The place named in the settings: by name, title or full node ID.
fn preferred(options: &[Destination], wanted: &str) -> Option<Destination> {
    let wanted = wanted.trim().to_lowercase();
    let wanted = if wanted.is_empty() { "inbox" } else { &wanted };
    let found = options.iter().find(|o| [&o.target, &o.title, &o.value].iter().any(|s| s.to_lowercase() == wanted) || o.value.to_lowercase() == format!("shortcut:{wanted}"));
    found.cloned().or_else(|| is_uuid(wanted).then(|| Destination { value: format!("configured:{wanted}"), title: "Saved Location".into(), target: wanted.to_owned() }))
}

fn inbox() -> Destination {
    Destination { value: "system:inbox".into(), title: "Inbox".into(), target: "inbox".into() }
}

fn web_link(target: &str) -> String {
    format!("{SITE}/#/{}", kit::part(target))
}

fn capture_screen(title: &str, target: &str) -> Value {
    json!({"kind": "capture", "to": {"title": title, "target": target}})
}

async fn bookmarks(ctx: &ExtensionContext) -> Result<Value, String> {
    Ok(sdk::read_store(ctx, BOOKMARKS).await?["list"].take())
}

impl Workflowy {
    fn owner(&self) -> String {
        Sha256::digest(self.key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = || web::Request::new(method.clone(), format!("{SITE}/api/v1/{path}")).bearer(&self.key).header("Accept", "application/json");
        kit::exchange(request, method == Method::GET, body, &[&self.key]).await
    }

    async fn saved(&self, ctx: &ExtensionContext) -> Option<Arc<Outline>> {
        let file = ctx.paths.data_dir.join("outline.json");
        let outline = tokio::task::spawn_blocking(move || read_file(&file)).await.ok()??;
        (outline.owner == self.owner()).then_some(outline)
    }

    async fn save(ctx: &ExtensionContext, outline: Arc<Outline>) -> Result<(), String> {
        let file = ctx.paths.data_dir.join("outline.json");
        tokio::task::spawn_blocking(move || write_file(&file, &outline)).await.map_err(|_| "Could not save the copy of your outline")?
    }

    /// Repeats a change of the service in the saved copy. If that fails, the next sync fixes it.
    async fn note(&self, ctx: &ExtensionContext, change: impl FnOnce(&mut Outline)) {
        if let Some(outline) = self.saved(ctx).await {
            let mut outline = (*outline).clone();
            change(&mut outline);
            let _ = Self::save(ctx, Arc::new(outline)).await;
        }
    }

    async fn sync(&self, ctx: &ExtensionContext) -> Result<Arc<Outline>, Fault> {
        // A second attempt right away would only be refused again, so this is sent once.
        let export = web::Request::get(format!("{SITE}/api/v1/nodes-export")).bearer(&self.key).header("Accept", "application/json").limit(96 * 1024 * 1024).timeout(90);
        let (export, targets) = tokio::join!(export.send(), self.call(Method::GET, "targets", None));
        let export = kit::answer(export?, &[&self.key]).map_err(|fault| match fault.status {
            429 => Fault { message: "Workflowy allows one full sync per minute. Try again in a minute.".into(), ..fault },
            _ => fault,
        })?;
        let rows = export["nodes"].as_array().or(export["items"].as_array()).ok_or("Workflowy sent an outline this extension does not understand")?;
        let old = self.saved(ctx).await;
        let places = match targets {
            Ok(targets) => places(&targets),
            Err(_) => old.map(|o| o.places.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| places(&Value::Null)),
        };
        let outline = Arc::new(Outline { owner: self.owner(), synced: Utc::now().timestamp(), nodes: flatten(rows), places });
        Self::save(ctx, outline.clone()).await?;
        Ok(outline)
    }

    /// The outline, synced if it is old. When that fails, the old one with a warning.
    async fn outline(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<Arc<Outline>, Fault> {
        let force = screen["force"].take() == true;
        let kept = self.saved(ctx).await;
        if let Some(kept) = kept.as_ref().filter(|_| !force) {
            let age = Utc::now().timestamp() - kept.synced;
            // After a failure, typing in the search field must not start one sync per letter.
            if (0..self.stale_minutes * 60).contains(&age) || screen["warning"].is_string() {
                return Ok(kept.clone());
            }
        }
        screen["warning"] = Value::Null;
        match (self.sync(ctx).await, kept) {
            (Ok(outline), _) => Ok(outline),
            (Err(fault), Some(kept)) if ![401, 403].contains(&fault.status) => {
                screen["warning"] = json!(fault.message);
                Ok(kept)
            }
            (Err(fault), _) => Err(fault),
        }
    }

    /// Destinations without a full sync: the saved places, or a short request for them.
    async fn destinations(&self, ctx: &ExtensionContext) -> Result<Vec<Destination>, Fault> {
        let places = match self.saved(ctx).await {
            Some(outline) => outline.places.clone(),
            None => places(&self.call(Method::GET, "targets", None).await?),
        };
        Ok(options(&places, &bookmarks(ctx).await?))
    }

    async fn insert(&self, ctx: &ExtensionContext, to: &str, name: &str, note: &str, kind: &str) -> Result<(), Fault> {
        let mut body = json!({"parent_id": to, "name": name, "position": self.position, "layoutMode": if kind == "todo" { "todo" } else { "bullets" }});
        if !note.is_empty() {
            body["note"] = json!(note);
        }
        let new = id(&self.call(Method::POST, "nodes", Some(body)).await?["item_id"]);
        if !new.is_empty() && is_uuid(to) {
            let node = Node { id: new, name: name.into(), note: note.into(), parent: to.into(), updated: Utc::now().timestamp(), ..Node::default() };
            self.note(ctx, |outline| outline.nodes.push(node)).await;
        }
        Ok(())
    }

    /// The commands without a screen.
    async fn direct(&self, ctx: &ExtensionContext, payload: &Value) -> CoreResult {
        if self.key.is_empty() {
            let _ = kit::open_settings(ctx).await;
            return Err("Enter your Workflowy API key in the extension settings".into());
        }
        if self.command == "sync-now" {
            let count = self.sync(ctx).await.map_err(|fault| fault.message)?.nodes.len();
            return Ok(ui::hud(&format!("Synced {count} {}", if count == 1 { "item" } else { "items" })));
        }
        let mut words = text(&payload["argumentValues"], "text").trim().to_owned();
        if words.is_empty() {
            let selected = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
            words = selected.as_str().unwrap_or_default().trim().to_owned();
        }
        if words.is_empty() {
            return Err("Type an item or select some text first".into());
        }
        let (to, kind, missing) = if self.command == "add-to-today" {
            (Destination { title: "Today".into(), target: "today".into(), ..inbox() }, "todo", false)
        } else if ["", "inbox"].contains(&self.capture_to.as_str()) {
            (inbox(), self.capture_type, false)
        } else {
            let found = preferred(&self.destinations(ctx).await.map_err(|fault| fault.message)?, &self.capture_to);
            let missing = found.is_none();
            (found.unwrap_or_else(inbox), self.capture_type, missing)
        };
        self.insert(ctx, &to.target, &words, "", kind).await.map_err(|fault| fault.message)?;
        Ok(ui::hud(&if missing { "Added to Inbox: the location in the settings was not found".into() } else { format!("Added to {}", to.title) }))
    }

    /// Opens in the app or on the web, the preferred one first.
    fn open_actions(&self, view: &mut View, target: &str) -> Vec<String> {
        let on_web = view.action(if self.web { "Open in Workflowy" } else { "Open on the Web" }, "open", web_link(target));
        let in_app = view.action(if self.web { "Open in Workflowy App" } else { "Open in Workflowy" }, "app", json!(target));
        if self.web { vec![on_web, in_app] } else { vec![in_app, on_web] }
    }

    fn node_actions(&self, view: &mut View, node: &Value, complete_first: bool) -> Vec<String> {
        let (key, name) = (text(node, "id"), text(node, "name"));
        let done = node["done"] == true;
        let toggle = view.action(if done { "Mark Incomplete" } else { "Mark Complete" }, "complete", json!([key, !done]));
        let mut actions = self.open_actions(view, key);
        actions.insert(if complete_first { 0 } else { 2 }, toggle);
        actions.push(view.action("Add Child Item", "push", capture_screen(name, key)));
        actions.push(kit::copy(view, "Copy Item Text", name, "Copied the text"));
        actions.push(kit::copy(view, "Copy Workflowy Link", &web_link(key), "Copied the link"));
        actions.push(view.action("Save as Bookmark", "push", json!({"kind": "bookmark", "node": key, "name": name})));
        actions
    }

    fn node_row(node: &Value, icon: Value, accessories: Vec<Value>, actions: Vec<String>) -> Value {
        let subtitle = if text(node, "path").is_empty() { text(node, "note") } else { text(node, "path") };
        Row { id: text(node, "id"), title: text(node, "name"), subtitle, icon, accessories, actions, ..Row::default() }.build()
    }

    fn warning(screen: &Value, actions: &[String]) -> Option<Value> {
        let warning = screen["warning"].as_str()?;
        Some(ui::list_item("not-synced", "Showing the last saved copy", &ui::clean_line(warning, 200), None, actions.to_vec()))
    }

    fn nodes(&self, screen: &Value, view: &mut View) -> Page {
        let sync = view.action("Sync Now", "sync", Value::Null);
        let tasks = self.command == "complete-task";
        let rows = array(&screen["rows"]).iter().map(|node| {
            let mut actions = self.node_actions(view, node, tasks);
            actions.push(sync.clone());
            let done = node["done"] == true;
            let mut notes = vec![];
            if !text(node, "path").is_empty() {
                notes.push(kit::note(ui::clean_line(text(node, "note"), 40)));
            }
            notes.extend(done.then(|| kit::tag("Completed", "green")));
            Self::node_row(node, kit::icon(if done { "check" } else { "dot" }, "SecondaryText"), notes, actions)
        });
        let mut rows: Vec<Value> = rows.collect();
        let actions = [sync];
        if let Some(warning) = Self::warning(screen, &actions).filter(|_| !rows.is_empty()) {
            rows.insert(0, warning);
        }
        if screen["kind"] == "tag" {
            let tag = text(screen, "tag");
            return Page::new(tag, kit::list(kit::rows_or(rows, "No Items", "No item has this tag any more.", &actions), json!({"searchBarPlaceholder": format!("Search items tagged {tag}")})));
        }
        let message = if text(screen, "query").is_empty() { "Your outline has nothing to show here." } else { "Try other words." };
        let (title, hint) = if tasks { ("Complete Task", "Search open items") } else { ("Search Workflowy", "Search your outline") };
        Page::new(title, kit::list(kit::rows_or(rows, "No Items", message, &actions), kit::searched(hint, screen)))
    }

    fn tag_list(screen: &Value, view: &mut View) -> Page {
        let sync = view.action("Sync Now", "sync", Value::Null);
        let rows = array(&screen["rows"]).iter().map(|row| {
            let tag = row[0].as_str().unwrap_or_default();
            let actions = vec![view.action("Show Items", "push", json!({"kind": "tag", "tag": tag})), sync.clone()];
            Row { id: tag, title: tag, icon: kit::icon("tag", "SecondaryText"), accessories: vec![kit::note(kit::show(&row[1]))], actions, ..Row::default() }.build()
        });
        let mut rows: Vec<Value> = rows.collect();
        let actions = [sync];
        if let Some(warning) = Self::warning(screen, &actions).filter(|_| !rows.is_empty()) {
            rows.insert(0, warning);
        }
        let message = if text(screen, "query").is_empty() { "Write #tags or @mentions in Workflowy to see them here." } else { "No tag matches what you typed." };
        Page::new("Tags", kit::list(kit::rows_or(rows, "No Tags", message, &actions), kit::searched("Search tags", screen)))
    }

    fn place_list(&self, screen: &Value, view: &mut View) -> Page {
        let sync = view.action("Sync Now", "sync", Value::Null);
        let mut row = |place: &Value| {
            let (title, target) = (text(place, "title"), text(place, "target"));
            let mut actions = self.open_actions(view, target);
            actions.push(view.action("Browse Items", "push", json!({"kind": "children", "local": true, "title": title, "target": target, "path": title})));
            actions.push(view.action("Add Item Here", "push", capture_screen(title, target)));
            let bookmark = place["bookmark"] == true;
            if bookmark {
                actions.push(kit::danger(view, "Delete Bookmark", "forget", json!(title)));
            }
            actions.push(sync.clone());
            let icon = kit::icon(if place["system"] == true { "star" } else { "bookmark" }, "SecondaryText");
            let key = format!("{}-{title}", if bookmark { "bookmark" } else { "place" });
            Row { id: &key, title, subtitle: text(place, "note"), icon, accessories: vec![kit::note(text(place, "preview"))], actions, ..Row::default() }.build()
        };
        let mut children = vec![];
        for (title, bookmark) in [("Workflowy", false), ("Bookmarks", true)] {
            let rows: Vec<Value> = array(&screen["rows"]).iter().filter(|p| (p["bookmark"] == true) == bookmark).map(&mut row).collect();
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        children.extend(Self::warning(screen, &[sync]));
        Page::new("Open Location", kit::list(children, json!({"searchBarPlaceholder": "Search shortcuts and bookmarks"})))
    }

    fn child_list(&self, screen: &Value, view: &mut View) -> Page {
        let (title, target, path) = (text(screen, "title"), text(screen, "target"), text(screen, "path"));
        let add = view.action("Add Item Here", "push", capture_screen(title, target));
        let update = refresh(view);
        let (rows, more) = kit::matching(screen, |n| format!("{} {}", text(n, "name"), text(n, "note")));
        let rows = rows.iter().map(|node| {
            let name = text(node, "name");
            let open = json!({"kind": "children", "local": true, "title": name, "target": node["id"], "path": format!("{path} > {name}")});
            let mut actions = vec![view.action("Browse Item", "push", open)];
            actions.extend(self.node_actions(view, node, true));
            actions.extend([add.clone(), update.clone()]);
            let icon = match text(node, "layout") {
                _ if node["done"] == true => "check",
                "todo" => "circle",
                "h1" | "h2" | "h3" => "text",
                _ => "dot",
            };
            let count = node["count"].as_u64().filter(|n| *n > 0).map(|n| kit::note(format!("{n} inside")));
            Self::node_row(node, kit::icon(icon, "SecondaryText"), count.into_iter().collect(), actions)
        });
        let rows = rows.collect();
        let message = if text(screen, "query").is_empty() { "Add the first item here." } else { "Try other words." };
        let hint = format!("Search in {title}");
        Page::new(path, kit::list(kit::rows_or(rows, "No Items", message, &[add, update]), kit::local(&hint, more)))
    }

    fn capture_form(&self, screen: &Value, view: &mut View) -> Page {
        let to = &screen["to"];
        let mut fields = vec![field("TextArea", "text", "Item", screen, json!(""), json!({"required": true, "placeholder": "Task or note"}))];
        if to.is_null() {
            fields.push(field("Dropdown", "destination", "Destination", screen, screen["first"].clone(), json!({"options": screen["options"]})));
        }
        fields.push(field("TextArea", "note", "Note", screen, json!(""), json!({})));
        // A child of an item is a bullet unless the user says otherwise.
        let kind = if to.is_null() { self.capture_type } else { "bullet" };
        fields.push(field("Dropdown", "type", "Type", screen, json!(kind), json!({"options": [["bullet", "Bullet"], ["todo", "Todo"]]})));
        let title = if to.is_null() { "Capture Item".to_owned() } else { format!("Add to {}", text(to, "title")) };
        Page::new(title, kit::form(fields, vec![view.submit("Capture Item", "capture", Value::Null)]))
    }
}

impl App for Workflowy {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "quick-capture-advanced" => json!({"kind": "capture"}),
            "open-bookmark" => json!({"kind": "places"}),
            "view-workflowy" => json!({"kind": "children", "local": true}),
            "browse-tags" => json!({"kind": "tags", "server": true}),
            _ => json!({"kind": "nodes", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("API Key Needed", "Create an API key on the Workflowy website and enter it in the extension settings.", Some(("Get an API Key", KEY_PAGE))));
        }
        let query = text(screen, "query").to_owned();
        match text(screen, "kind") {
            "nodes" => {
                let outline = self.outline(ctx, screen).await?;
                screen["rows"] = outline.rows(&outline.search(&query, self.command == "complete-task"));
            }
            "tags" => {
                let outline = self.outline(ctx, screen).await?;
                screen["rows"] = json!(matching_tags(&outline.nodes, &query).into_iter().take(kit::ROWS * 2).collect::<Vec<_>>());
            }
            "tag" => {
                let outline = self.outline(ctx, screen).await?;
                let tag = text(screen, "tag").to_owned();
                let mut nodes: Vec<&Node> = outline.nodes.iter().filter(|n| tags_of(n).contains(&tag)).collect();
                nodes.sort_by_key(|n| (n.done, std::cmp::Reverse(n.updated)));
                nodes.truncate(kit::ROWS);
                screen["rows"] = outline.rows(&nodes);
            }
            "places" => {
                let outline = self.outline(ctx, screen).await?;
                let saved = bookmarks(ctx).await?;
                let mut rows: Vec<Value> = outline
                    .places
                    .iter()
                    .map(|p| json!({"title": p.label, "target": if p.node.is_empty() { &p.name } else { &p.node }, "system": p.system, "preview": outline.preview(&p.node)}))
                    .collect();
                rows.extend(saved.as_object().into_iter().flatten().map(|(name, saved)| {
                    json!({"title": name, "target": saved["id"], "note": saved["note"], "bookmark": true, "preview": outline.preview(text(saved, "id"))})
                }));
                screen["rows"] = json!(rows);
            }
            "children" => {
                if screen["target"].is_null() {
                    let options = self.destinations(ctx).await?;
                    let place = preferred(&options, &self.view_from).ok_or_else(|| {
                        Fault::setup("Location Not Found", "The default location in the extension settings is not a shortcut, a bookmark or a full node ID of your account.", None)
                    })?;
                    screen["path"] = json!(place.title);
                    screen["title"] = json!(place.title);
                    screen["target"] = json!(place.target);
                }
                let body = self.call(Method::GET, &format!("nodes?{}", kit::query(&[("parent_id", text(screen, "target"))])), None).await?;
                let mut nodes = kit::listed(&body, "/nodes")?;
                nodes.sort_by_key(|n| n["priority"].as_i64().unwrap_or_default());
                let mut counts: HashMap<String, usize> = nodes.iter().map(|n| (id(&n["id"]), 0)).collect();
                if let Some(outline) = self.saved(ctx).await {
                    for node in &outline.nodes {
                        if let Some(count) = counts.get_mut(&node.parent) {
                            *count += 1;
                        }
                    }
                }
                let row = |n: &Value| {
                    let key = id(&n["id"]);
                    json!({"id": key, "name": kit::short(&plain(&n["name"])), "note": kit::short(&plain(&n["note"])), "done": n["completedAt"].as_f64().is_some_and(|t| t > 0.0),
                           "layout": n["data"]["layoutMode"], "count": counts.get(&key)})
                };
                screen["rows"] = nodes.iter().map(row).collect();
            }
            "capture" if screen["to"].is_null() => {
                let options = self.destinations(ctx).await?;
                let first = preferred(&options, &self.capture_to).unwrap_or_else(inbox);
                let mut all: BTreeMap<usize, Value> = options.iter().enumerate().map(|(n, o)| (n + 1, json!([o.value, o.title, o.target]))).collect();
                if !options.iter().any(|o| o.value == first.value) {
                    all.insert(0, json!([first.value, first.title, first.target]));
                }
                screen["options"] = all.into_values().collect();
                screen["first"] = json!(first.value);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "tags" => Self::tag_list(screen, view),
            "places" => self.place_list(screen, view),
            "children" => self.child_list(screen, view),
            "capture" => self.capture_form(screen, view),
            "bookmark" => {
                let fields = vec![
                    field("TextField", "name", "Name", screen, json!(text(screen, "name")), json!({"required": true})),
                    field("TextArea", "note", "Note", screen, json!(""), json!({})),
                ];
                Page::new("Save as Bookmark", kit::form(fields, vec![view.submit("Save Bookmark", "remember", Value::Null)]))
            }
            _ => self.nodes(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sync" => {
                screen["force"] = json!(true);
                Ok(After::Reload)
            }
            "app" => {
                let target = format!("workflowy://workflowy.com/#/{}", kit::part(data.as_str().unwrap_or_default()));
                let reply = ctx.host("host.shell.open", json!({"target": target})).await;
                reply.map_err(|_| Fault::titled("Workflowy Did Not Open", "Is the desktop app installed? You can also open links on the web; see the extension settings."))?;
                Ok(After::Stay)
            }
            "complete" => {
                let (key, done) = (id(&data[0]), data[1] == true);
                self.call(Method::POST, &format!("nodes/{}/{}", kit::part(&key), if done { "complete" } else { "uncomplete" }), None).await?;
                self.note(ctx, |outline| {
                    if let Some(node) = outline.nodes.iter_mut().find(|n| n.id == key) {
                        node.done = done;
                        node.updated = Utc::now().timestamp();
                    }
                })
                .await;
                Ok(After::Changed(if done { "Marked Complete" } else { "Marked Incomplete" }.into(), String::new()))
            }
            "capture" => {
                let words = kit::entry(payload, "text");
                if words.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("text", "Type an item".into())]));
                }
                kit::typed(screen, payload);
                let fixed = screen["to"].is_object();
                let (title, target) = if fixed {
                    (text(&screen["to"], "title").to_owned(), text(&screen["to"], "target").to_owned())
                } else {
                    let wanted = kit::entry(payload, "destination");
                    let to = array(&screen["options"]).iter().find(|o| o[0] == wanted).ok_or_else(|| Fault::titled("No Destination", "Choose a destination."))?;
                    (kit::show(&to[1]), kit::show(&to[2]))
                };
                self.insert(ctx, &target, words, kit::entry(payload, "note"), kit::entry(payload, "type")).await?;
                let title = format!("Added to {title}");
                Ok(if fixed { After::Done(title, String::new()) } else { After::Finished(json!({"title": title, "message": words, "links": [["Open on the Web", web_link(&target)]]})) })
            }
            "remember" => {
                let (name, note) = (kit::short(kit::entry(payload, "name")), kit::entry(payload, "note").to_owned());
                let node = text(screen, "node").to_owned();
                let taken = bookmarks(ctx).await?[&name]["id"].as_str().is_some_and(|other| other != node);
                if name.is_empty() || taken {
                    let error = if taken { "Another bookmark has this name" } else { "Enter a name" };
                    return Err(kit::invalid(screen, payload, &[("name", error.into())]));
                }
                let title = name.clone();
                sdk::update_store(ctx, BOOKMARKS, move |store| {
                    store["list"][&name] = json!({"id": node, "note": note});
                    Ok(())
                })
                .await?;
                Ok(After::Done("Bookmark Saved".into(), title))
            }
            "forget" => {
                let name = data.as_str().unwrap_or_default().to_owned();
                if !kit::confirm(ctx, "Delete this bookmark?", &name, "Delete Bookmark").await? {
                    return Ok(After::Stay);
                }
                sdk::update_store(ctx, BOOKMARKS, move |store| {
                    if let Some(list) = store["list"].as_object_mut() {
                        list.remove(&name);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Bookmark Deleted".into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let value = |name: &str| text(preferences, name).trim().to_owned();
    let app = Workflowy {
        key: value("apiKey"),
        stale_minutes: value("cacheStaleMinutes").parse().ok().filter(|n| (1..=525_600).contains(n)).unwrap_or(60),
        position: if value("capturePosition") == "bottom" { "bottom" } else { "top" },
        capture_to: value("quickCaptureDefaultTarget").to_lowercase(),
        capture_type: if value("quickCaptureDefaultType") == "bullet" { "bullet" } else { "todo" },
        view_from: value("viewDefaultTarget"),
        web: value("openWorkflowyLocationTarget") == "web",
        command: command.to_owned(),
    };
    if ["quick-capture", "add-to-today", "sync-now"].contains(&command) {
        return if op == "extension:run-command" { app.direct(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11111111-1111-1111-1111-111111111111";

    fn outline() -> Outline {
        let export = json!([
            {"id": "a", "name": "Работа <b>важно</b>", "parent_id": null, "modifiedAt": 5},
            {"id": "b", "name": "Call #Дом &amp; @anna", "note": "plan", "parent_id": "a", "priority": 2, "modifiedAt": 9},
            {"id": "c", "name": "Plan 😀", "parent_id": "a", "priority": 1, "completedAt": 3, "modifiedAt": 7},
        ]);
        Outline { nodes: flatten(array(&export)), ..Outline::default() }
    }

    #[test]
    fn both_kinds_of_export_are_read() {
        let flat = outline();
        assert_eq!(flat.nodes[0].name, "Работа важно");
        assert_eq!((flat.nodes[1].parent.as_str(), flat.nodes[1].name.as_str()), ("a", "Call #Дом & @anna"));
        assert!(flat.nodes[2].done && !flat.nodes[1].done);
        let tree = flatten(array(&json!([{"id": "a", "nm": "A", "ch": [{"id": "b", "nm": "B", "no": "n", "cp": 5, "lm": 8, "pr": 3}]}, {"nm": "no id"}, 7])));
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[1], Node { id: "b".into(), name: "B".into(), note: "n".into(), parent: "a".into(), done: true, order: 3, updated: 8 });
    }

    #[test]
    fn search_puts_names_before_notes() {
        let outline = outline();
        let ids = |query: &str, open: bool| outline.search(query, open).iter().map(|n| n.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("PLAN", false), ["c", "b"]);
        assert_eq!(ids("plan", true), ["b"]);
        assert_eq!(ids("", false), ["b", "c", "a"]);
        assert_eq!(ids("важно работа", false), ["a"]);
        assert!(ids("нет такого", false).is_empty());
        assert_eq!(outline.rows(&outline.search("anna", false))[0]["path"], "Работа важно");
        assert_eq!(outline.preview("a"), "Plan 😀 • Call #Дом & @anna");
    }

    #[test]
    fn parents_in_a_circle_do_not_hang() {
        let outline = Outline { nodes: flatten(array(&json!([{"id": "a", "name": "A", "parent_id": "b"}, {"id": "b", "name": "B", "parent_id": "a"}]))), ..Outline::default() };
        assert_eq!(array(&outline.rows(&outline.search("", false))).len(), 2);
    }

    #[test]
    fn tags_are_words_after_a_sign() {
        assert_eq!(tags("#Дом #a-b, @Anna mail me@x.example #дом https://x/#y"), ["#дом", "#a-b", "@anna"]);
        let nodes = flatten(array(&json!([{"id": "1", "name": "#work #homework"}, {"id": "2", "name": "#work @wo"}])));
        let names = |query: &str| matching_tags(&nodes, query).into_iter().map(|(tag, _)| tag).collect::<Vec<_>>();
        assert_eq!(names(""), ["#work", "#homework", "@wo"]);
        assert_eq!(names("wo"), ["@wo", "#work", "#homework"]);
        assert_eq!(names("#work"), ["#work"]);
    }

    #[test]
    fn a_destination_is_found_by_any_of_its_names() {
        let places = places(&json!({"targets": [{"key": "ideas", "label": "<b>Идеи</b>", "node_id": A}, {"key": "today", "type": "system"}, {}]}));
        assert_eq!(places.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["inbox", "today", "tomorrow", "next_week", "ideas"]);
        let options = options(&places, &json!({"Книги": {"id": "b1"}}));
        for (wanted, target) in [("", "inbox"), ("Today", "today"), ("ideas", A), ("идеи", A), ("книги", "b1"), ("Next Week", "next_week")] {
            assert_eq!(preferred(&options, wanted).unwrap().target, target, "{wanted}");
        }
        assert_eq!(preferred(&options, &A.replace('1', "2")).unwrap().title, "Saved Location");
        assert_eq!(preferred(&options, "nowhere"), None);
    }

    #[test]
    fn the_copy_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("deep").join("outline.json");
        assert!(read_file(&file).is_none());
        write_file(&file, &outline()).unwrap();
        assert_eq!(read_file(&file).unwrap().nodes, outline().nodes);
        fs::write(&file, "{broken").unwrap();
        assert!(read_file(&file).is_none());
    }
}
