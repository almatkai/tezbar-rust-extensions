//! React Icons: search the icon sets of the npm package, copy, paste, download, pin.
//!
//! Names and drawings are read from the published package when they are needed and kept in the
//! extension's own folder, because a set can be several megabytes.
mod drawing;

use crate::{
    files,
    kit::{self, After, App, Fault, View},
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PACKAGE: &str = "https://cdn.jsdelivr.net/npm/react-icons@5";
const STORE: &str = "icons";
const ALL: &str = "all";
/// Kept files are fetched again after this time. New icons appear a few times a year.
const FRESH: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const RECENT: usize = 20;
const PINNED: usize = 100;
/// The app refuses views above 2 MB; drawings are most of it.
const DRAWINGS: usize = 1_300_000;

struct Icons;

/// One file of the package, from the extension's folder or the network.
async fn part(ctx: &ExtensionContext, name: String, again: bool) -> Result<Arc<String>, Fault> {
    let file: PathBuf = ctx.paths.data_dir.join("package").join(name.replace('/', "_"));
    let kept = {
        let file = file.clone();
        files::blocking(move || {
            let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
            Ok(std::fs::read_to_string(&file).ok().filter(|text| !text.is_empty()).zip(age))
        })
        .await?
    };
    if let Some((text, age)) = &kept {
        if *age < FRESH && !again {
            return Ok(Arc::new(text.clone()));
        }
    }
    let url = format!("{PACKAGE}/{name}");
    let reply = kit::read(|| web::Request::get(url.as_str()).follow().limit(24 * 1024 * 1024).timeout(60)).await;
    let fault = match reply {
        Ok(reply) if reply.ok() => {
            let text = reply.text();
            if text.contains("export ") {
                let saved = text.clone();
                files::blocking(move || {
                    let folder = file.parent().unwrap_or(&file);
                    std::fs::create_dir_all(folder).map_err(|e| format!("Could not keep the icons: {e}"))?;
                    let temp = files::temporary(folder, "part")?;
                    std::fs::write(&temp, saved).map_err(|e| format!("Could not keep the icons: {e}"))?;
                    temp.persist(&file).map_err(|e| format!("Could not keep the icons: {}", e.error))
                })
                .await?;
                return Ok(Arc::new(text));
            }
            Fault::titled("Unreadable Answer", "The package server sent something that is not an icon set. Try again later.")
        }
        Ok(reply) => kit::refused(reply.status, "The package server"),
        Err(error) => error.into(),
    };
    // Older icons are better than none.
    match kept {
        Some((text, _)) if !again => Ok(Arc::new(text)),
        _ => Err(fault),
    }
}

/// Keeps `[id, name]` of every set, in the order of the package.
fn read_sets(manifest: &str) -> Vec<Value> {
    let inside = manifest.find('[').and_then(|start| manifest.get(start..=manifest.rfind(']')?));
    let sets: Value = inside.and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
    let good = |id: &str| !id.is_empty() && id.len() < 20 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let pair = |set: &Value| {
        let (id, name) = (kit::text(set, "id"), ui::clean_line(kit::text(set, "name"), 100));
        (good(id) && !name.is_empty()).then(|| json!([id, name]))
    };
    kit::array(&sets).iter().filter_map(pair).collect()
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() < 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Lines like `export declare const FiActivity: IconType;`.
fn read_names(types: &str) -> Vec<String> {
    let name = |line: &str| line.trim().strip_prefix("export declare const ")?.split(':').next().map(str::trim).filter(|n| is_name(n)).map(str::to_owned);
    types.lines().filter_map(name).collect()
}

/// "FiArrowUpRight" with the words "arrow up right" too, so both ways of typing find it.
fn searchable(name: &str) -> String {
    let mut out = name.to_lowercase();
    out.push(' ');
    let mut before = 'A';
    for c in name.chars() {
        if c.is_ascii_uppercase() && !before.is_ascii_uppercase() || c.is_ascii_digit() != before.is_ascii_digit() {
            out.push(' ');
        }
        out.push(c.to_ascii_lowercase());
        before = c;
    }
    out
}

type Names = Arc<Vec<(String, String)>>;

/// Names and search texts of a set, kept in memory for the time the extension runs.
async fn names(ctx: &ExtensionContext, set: String, again: bool) -> Result<Names, Fault> {
    static KNOWN: OnceLock<Mutex<HashMap<String, Names>>> = OnceLock::new();
    let known = || KNOWN.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = known().get(&set).filter(|_| !again) {
        return Ok(found.clone());
    }
    let types = part(ctx, format!("{set}/index.d.ts"), again).await?;
    let found: Names = Arc::new(read_names(&types).into_iter().map(|name| (searchable(&name), name)).collect());
    known().insert(set, found.clone());
    Ok(found)
}

/// The drawings of some icons of one set. Those that cannot be read are missing from the answer.
async fn drawings(ctx: &ExtensionContext, set: String, wanted: HashSet<String>) -> Result<HashMap<String, String>, Fault> {
    let module = part(ctx, format!("{set}/index.mjs"), false).await?;
    let read = files::blocking(move || Ok(drawing::find(&module, &wanted)));
    Ok(read.await?)
}

async fn one_drawing(ctx: &ExtensionContext, icon: &Value) -> Result<String, Fault> {
    let name = kit::text(icon, "name");
    let mut found = drawings(ctx, kit::text(icon, "set").into(), HashSet::from([name.to_owned()])).await?;
    found.remove(name).ok_or_else(|| Fault::titled("No Drawing", format!("{name} has no drawing that can be read.")))
}

fn has(list: &Value, icon: &Value) -> bool {
    kit::array(list).iter().any(|known| known == icon)
}

fn without(list: &Value, icon: &Value) -> Vec<Value> {
    kit::array(list).iter().filter(|known| *known != icon).cloned().collect()
}

/// Moves a pinned icon by some places among the pins of `set` that are on screen.
fn shift(pins: &Value, icon: &Value, by: i64, set: &str) -> Vec<Value> {
    let mut all = kit::array(pins).to_vec();
    let shown: Vec<usize> = (0..all.len()).filter(|i| set == ALL || all[*i]["set"] == set).collect();
    let Some(at) = shown.iter().position(|i| all[*i] == *icon) else { return all };
    let to = i64::try_from(at).unwrap_or(0).saturating_add(by);
    let Some(to) = usize::try_from(to).ok().filter(|to| *to < shown.len()) else { return all };
    let moved = all.remove(shown[at]);
    all.insert(shown[to], moved);
    all
}

fn columns(payload: &Value) -> usize {
    match kit::text(&payload["preferences"], "size") {
        "5" => 5,
        "6" => 6,
        _ => 8,
    }
}

impl Icons {
    /// Which icons of the search are on the page, and how many there are in all.
    async fn search(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(Vec<Value>, usize), Fault> {
        let (set, query) = (kit::text(screen, "set").to_owned(), kit::text(screen, "query").to_lowercase());
        let again = screen["again"].take() == true;
        let sets: Vec<String> = if set == ALL { kit::array(&screen["sets"]).iter().filter_map(|s| s[0].as_str()).map(str::to_owned).collect() } else { vec![set.clone()] };
        if set == ALL && query.chars().count() < 2 {
            return Ok((vec![], 0));
        }
        let answers = kit::fan_out(sets.clone(), 6, |set| {
            let ctx = ctx.clone();
            async move { names(&ctx, set, again).await }
        })
        .await;
        let failed = answers.iter().filter(|a| a.is_err()).count();
        if failed == answers.len() {
            return Err(answers.into_iter().find_map(Result::err).unwrap_or_else(|| "There are no icon sets".into()));
        }
        screen["failed"] = json!(failed);
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found = vec![];
        for (set, names) in sets.iter().zip(&answers) {
            let Ok(names) = names else { continue };
            let hits = names.iter().filter(|(text, _)| words.iter().all(|word| text.contains(word)));
            found.extend(hits.map(|(_, name)| json!({"set": set, "name": name})));
        }
        let size = screen["columns"].as_u64().map_or(8, |n| n as usize) * 12;
        let last = found.len().saturating_sub(1) / size;
        let page = screen["page"].as_u64().map_or(0, |n| n as usize).min(last);
        screen["page"] = json!(page);
        Ok((found.iter().skip(page * size).take(size).cloned().collect(), found.len()))
    }

    fn item(&self, screen: &Value, icon: &Value, group: &str, budget: &mut usize, view: &mut View) -> Value {
        let (set, name) = (kit::text(icon, "set"), kit::text(icon, "name"));
        let paste = screen["paste"] == true;
        let snippets = [("Icon Name", name.to_owned()), ("Component", format!("<{name} />")), ("Import Statement", format!("import {{ {name} }} from \"react-icons/{set}\";"))];
        let mut ids = vec![];
        for paste in [paste, !paste] {
            for (label, code) in &snippets {
                let title = format!("{} {label}", if paste { "Paste" } else { "Copy" });
                ids.push(view.action(&title, "use", json!({"icon": icon, "code": code, "paste": paste})));
            }
        }
        ids.push(view.action("Copy SVG", "copy-svg", icon.clone()));
        ids.push(view.action("Download SVG", "download", icon.clone()));
        if has(&screen["pinned"], icon) {
            ids.push(view.action("Unpin Icon", "unpin", icon.clone()));
        } else {
            ids.push(view.action("Pin Icon", "pin", icon.clone()));
        }
        kit::key(view, &["cmd", "shift"], "p");
        if group == "pinned" {
            let columns = screen["columns"].as_i64().unwrap_or(8);
            for (title, by) in [("Move Left", -1), ("Move Right", 1), ("Move Up", -columns), ("Move Down", columns)] {
                ids.push(view.action(title, "move", json!({"icon": icon, "by": by})));
            }
            ids.push(view.action("Clear Pinned Icons", "clear-pinned", Value::Null));
        }
        if group == "recent" {
            ids.push(view.action("Remove from Recent", "forget", icon.clone()));
            ids.push(view.action("Clear Recent Icons", "clear-recent", Value::Null));
        }
        if group == "icons" {
            self.pages(screen, view, &mut ids);
        }
        ids.push(view.action("Refresh Icons", "again", Value::Null));
        // One drawing per theme, since the app does not recolour images.
        let drawn = screen["drawings"][format!("{set}/{name}")].as_str().map(|svg| {
            ["#1f2328", "#f0f3f6"].map(|colour| kit::data_uri("image/svg+xml", svg.replace("currentColor", colour).as_bytes()))
        });
        let content = match drawn {
            Some([light, dark]) if light.len() + dark.len() <= *budget => {
                *budget -= light.len() + dark.len();
                json!({"value": {"source": {"light": light, "dark": dark}}, "tooltip": name})
            }
            _ => json!({"value": {"source": "◇"}, "tooltip": name}),
        };
        let subtitle = if kit::text(screen, "set") == ALL { set } else { "" };
        ui::node("Grid.Item", json!({"id": format!("{group}/{set}/{name}"), "title": name, "subtitle": subtitle, "content": content, "actionIds": ids}), vec![])
    }

    fn pages(&self, screen: &Value, view: &mut View, ids: &mut Vec<String>) {
        let (page, size) = (screen["page"].as_u64().unwrap_or(0), screen["columns"].as_u64().unwrap_or(8) * 12);
        if (page + 1) * size < screen["total"].as_u64().unwrap_or(0) {
            ids.push(view.action("Next Page", "page", json!(page + 1)));
            kit::key(view, &["cmd"], "arrowRight");
        }
        if page > 0 {
            ids.push(view.action("Previous Page", "page", json!(page - 1)));
            kit::key(view, &["cmd"], "arrowLeft");
        }
    }
}

/// Saves pins, recent icons or the chosen set, and shows the new state on the screen.
async fn keep(ctx: &ExtensionContext, screen: &mut Value, name: &'static str, value: Value) -> Result<(), Fault> {
    screen[name] = value.clone();
    sdk::update_store(ctx, STORE, move |store| {
        store[name] = value;
        Ok(())
    })
    .await?;
    Ok(())
}

impl App for Icons {
    fn home(&self, payload: &Value) -> Value {
        let settings = &payload["preferences"];
        json!({
            "server": true, "grid": true, "query": "", "page": 0, "columns": columns(payload),
            "paste": kit::text(settings, "action") == "Paste", "folder": kit::text(settings, "downloadDirectory"),
        })
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        for name in ["pinned", "recent"] {
            screen[name] = saved[name].clone();
        }
        if kit::array(&screen["sets"]).is_empty() {
            let sets = read_sets(&part(ctx, "lib/iconsManifest.mjs".into(), false).await?);
            if sets.is_empty() {
                return Err(Fault::titled("No Icon Sets", "The list of icon sets could not be read. Try again later."));
            }
            screen["sets"] = Value::Array(sets);
        }
        if screen["set"].is_null() {
            let wanted = kit::text(&saved, "set");
            let sets = kit::array(&screen["sets"]);
            let known = wanted == ALL || sets.iter().any(|s| s[0] == wanted);
            screen["set"] = if known { json!(wanted) } else { sets.first().map(|s| s[0].clone()).unwrap_or_default() };
        }
        // Another query starts at its first page.
        let asked = json!([screen["set"], screen["query"]]);
        if screen["asked"] != asked {
            (screen["page"], screen["asked"]) = (json!(0), asked);
        }
        let (icons, total) = self.search(ctx, screen).await?;
        let set = kit::text(screen, "set").to_owned();
        let mut wanted: HashMap<String, HashSet<String>> = HashMap::new();
        let extra = ["pinned", "recent"].iter().flat_map(|list| kit::array(&screen[*list])).filter(|i| set == ALL || i["set"] == set.as_str());
        for icon in icons.iter().chain(extra) {
            wanted.entry(kit::text(icon, "set").into()).or_default().insert(kit::text(icon, "name").into());
        }
        let answers = kit::fan_out(wanted.into_iter().collect(), 4, |(set, names)| {
            let ctx = ctx.clone();
            async move { drawings(&ctx, set.clone(), names).await.map(|found| (set, found)) }
        })
        .await;
        // Names work without drawings, so a set that cannot be drawn is only mentioned.
        screen["undrawn"] = json!(answers.iter().filter(|a| a.is_err()).count());
        let drawn = answers.into_iter().flatten().flat_map(|(set, found)| found.into_iter().map(move |(name, svg)| (format!("{set}/{name}"), json!(svg))));
        screen["drawings"] = Value::Object(drawn.collect());
        (screen["icons"], screen["total"]) = (Value::Array(icons), json!(total));
        Ok(())
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        let mut props = kit::searched(screen, "Search icons by name");
        props["columns"] = screen["columns"].clone();
        let sets = kit::array(&screen["sets"]);
        if !sets.is_empty() {
            let options = [(ALL, "All Categories")].into_iter().chain(sets.iter().filter_map(|s| Some((s[0].as_str()?, s[1].as_str()?))));
            props["searchBarAccessory"] = view.dropdown("Icon Set", kit::text(screen, "set"), "set", options);
        }
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let set = kit::text(screen, "set");
        let query = kit::text(screen, "query");
        let mut budget = DRAWINGS;
        let mut children = vec![];
        for (list, title) in [("pinned", "Pinned"), ("recent", "Recent")] {
            let shown = kit::array(&screen[list]).iter().filter(|i| set == ALL || i["set"] == set);
            let shown = shown.filter(|i| query.to_lowercase().split_whitespace().all(|w| searchable(kit::text(i, "name")).contains(w)));
            let items: Vec<Value> = shown.map(|icon| self.item(screen, icon, list, &mut budget, view)).collect();
            if !items.is_empty() {
                children.push(ui::node("Grid.Section", json!({"title": title}), items));
            }
        }
        let icons = kit::array(&screen["icons"]);
        if !icons.is_empty() {
            let items = icons.iter().map(|icon| self.item(screen, icon, "icons", &mut budget, view)).collect();
            let first = screen["page"].as_u64().unwrap_or(0) * screen["columns"].as_u64().unwrap_or(8) * 12 + 1;
            let mut note = format!("{first} to {} of {}", first + icons.len() as u64 - 1, screen["total"]);
            for (count, what) in [("failed", "could not be loaded"), ("undrawn", "could not be drawn")] {
                if let Some(n) = screen[count].as_u64().filter(|n| *n > 0) {
                    note.push_str(&format!(" · {} {what}", files::plural(n as usize, "set")));
                }
            }
            children.push(ui::node("Grid.Section", json!({"title": "Icons", "subtitle": note}), items));
        }
        if children.is_empty() {
            let ids = [view.action("Refresh Icons", "again", Value::Null)];
            let (title, message) = if set == ALL && query.chars().count() < 2 {
                ("Search All Categories", "Type at least two characters, or choose one icon set in the menu.")
            } else {
                ("No Icons Found", "Try another word or another icon set.")
            };
            children.push(ui::empty("Grid.EmptyView", title, message, &ids));
        }
        let frame = self.frame(screen, view);
        ("React Icons".into(), ui::node("Grid", frame, children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let set = kit::text(screen, "set").to_owned();
        let icon = if data["icon"].is_object() { data["icon"].clone() } else { data.clone() };
        let name = kit::text(&icon, "name").to_owned();
        match verb {
            "set" => {
                let chosen = kit::text(&payload["formValues"], "value");
                if chosen != ALL && !kit::array(&screen["sets"]).iter().any(|s| s[0] == chosen) {
                    return Ok(After::Redraw);
                }
                keep(ctx, screen, "set", json!(chosen)).await?;
                return Ok(After::Reload);
            }
            "again" => {
                screen["again"] = json!(true);
                return Ok(After::Reload);
            }
            "page" => {
                screen["page"] = data;
                return Ok(After::Reload);
            }
            "use" => {
                let code = kit::text(&data, "code");
                let said = if data["paste"] == true {
                    ui::checked(ctx.host("host.clipboard.pasteText", json!({"text": code})).await?, "Tezbar could not paste the text")?;
                    "Pasted"
                } else {
                    ui::checked(sdk::copy(ctx, code).await?, "Tezbar could not write to the clipboard")?;
                    "Copied"
                };
                self.remember(ctx, screen, icon).await?;
                return Ok(After::Said(said.into(), code.into()));
            }
            "copy-svg" => {
                let svg = one_drawing(ctx, &icon).await?;
                ui::checked(sdk::copy(ctx, &svg).await?, "Tezbar could not write to the clipboard")?;
                self.remember(ctx, screen, icon).await?;
                return Ok(After::Said("SVG Copied".into(), name));
            }
            "download" => {
                let svg = one_drawing(ctx, &icon).await?;
                let folder = files::folder(kit::text(screen, "folder")).await?;
                let path = files::save(&folder, &format!("{}.svg", files::safe_name(&name)), svg.into_bytes()).await?;
                self.remember(ctx, screen, icon).await?;
                return Ok(After::Said("SVG Saved".into(), path.to_string_lossy().into_owned()));
            }
            "pin" => {
                let mut pins = without(&screen["pinned"], &icon);
                if pins.len() >= PINNED {
                    return Err(Fault::titled("Too Many Pins", format!("At most {PINNED} icons can be pinned.")));
                }
                pins.push(icon);
                keep(ctx, screen, "pinned", Value::Array(pins)).await?;
            }
            "unpin" => {
                let pins = without(&screen["pinned"], &icon);
                keep(ctx, screen, "pinned", Value::Array(pins)).await?;
            }
            "move" => {
                let pins = shift(&screen["pinned"], &icon, data["by"].as_i64().unwrap_or(0), &set);
                keep(ctx, screen, "pinned", Value::Array(pins)).await?;
            }
            "forget" => {
                let recent = without(&screen["recent"], &icon);
                keep(ctx, screen, "recent", Value::Array(recent)).await?;
            }
            "clear-pinned" | "clear-recent" => {
                let list = if verb == "clear-pinned" { "pinned" } else { "recent" };
                let kept: Vec<Value> = kit::array(&screen[list]).iter().filter(|i| set != ALL && i["set"] != set.as_str()).cloned().collect();
                keep(ctx, screen, list, Value::Array(kept)).await?;
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

impl Icons {
    /// Puts an icon in front of the recent ones, of which every set keeps a few.
    async fn remember(&self, ctx: &ExtensionContext, screen: &mut Value, icon: Value) -> Result<(), Fault> {
        let set = icon["set"].clone();
        let mut recent = without(&screen["recent"], &icon);
        recent.insert(0, icon);
        let mut count = 0;
        recent.retain(|i| {
            count += usize::from(i["set"] == set);
            i["set"] != set || count <= RECENT
        });
        keep(ctx, screen, "recent", Value::Array(recent)).await
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Icons, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_files_are_read_defensively() {
        let manifest = "export var IconsManifest = [\n {\"id\": \"fi\", \"name\": \"Feather\", \"license\": \"MIT\"}, {\"id\": \"../x\", \"name\": \"Bad\"}, {\"id\": \"bi\"}\n];";
        assert_eq!(read_sets(manifest), [json!(["fi", "Feather"])]);
        for bad in ["", "]", "][", "[", "export var A = [1, null];", "привет"] {
            assert!(read_sets(bad).is_empty(), "{bad}");
        }
        let types = "import type { IconType } from '../lib/index'\nexport declare const FiActivity: IconType;\nexport declare const Fi-x: IconType;\nexport declare const";
        assert_eq!(read_names(types), ["FiActivity"]);
    }

    #[test]
    fn names_can_be_typed_with_and_without_spaces() {
        let text = searchable("FiArrowUpRight2");
        for word in ["arrowup", "arrow", "fiarrow", " up", "2"] {
            assert!(text.contains(word), "{word} in {text}");
        }
    }

    #[test]
    fn pins_move_among_the_ones_on_screen() {
        let icon = |set: &str, name: &str| json!({"set": set, "name": name});
        let pins = json!([icon("a", "1"), icon("b", "x"), icon("a", "2"), icon("a", "3")]);
        let order = |list: Vec<Value>| list.iter().map(|i| kit::text(i, "name").to_owned()).collect::<String>();
        assert_eq!(order(shift(&pins, &icon("a", "1"), 1, "a")), "x21" .to_owned() + "3");
        assert_eq!(order(shift(&pins, &icon("a", "3"), -2, "a")), "31x2");
        assert_eq!(order(shift(&pins, &icon("a", "1"), -1, "a")), "1x23");
        assert_eq!(order(shift(&pins, &icon("a", "9"), 1, ALL)), "1x23");
        assert_eq!(order(shift(&pins, &icon("a", "1"), 1, ALL)), "x123");
    }
}
