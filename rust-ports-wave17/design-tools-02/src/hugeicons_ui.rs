//! Hugeicons: search, preview and copy icons, and keep them in folders.
//!
//! Every screen that shows icons keeps them in `screen["icons"]`; actions carry their place there.
mod code;
mod sets;
mod shelf;

use crate::{
    files,
    kit::{self, text, After, App, Fault, View, BUDGET},
};
use serde_json::{json, Value};
use shelf::{Folder, Icon, Label, FAVORITES};
use std::{collections::BTreeSet, process::Stdio, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SETTINGS: &str = "settings";
const ALL_STYLES: &str = "default";
const RECENT: usize = 8;
/// Icons of one search on the screen.
const MOST: usize = 300;

/// Value, name, and the colour of the app that is nearest.
const COLORS: [(&str, &str, &str); 10] = [
    ("auto", "Auto", "PrimaryText"),
    ("#FFFFFF", "White", "PrimaryText"),
    ("#000000", "Black", "SecondaryText"),
    ("#FF3B30", "Red", "Red"),
    ("#FF9500", "Orange", "Orange"),
    ("#FFCC00", "Yellow", "Yellow"),
    ("#34C759", "Green", "Green"),
    ("#007AFF", "Blue", "Blue"),
    ("#AF52DE", "Purple", "Purple"),
    ("#FF2D55", "Magenta", "Magenta"),
];
const SIZES: [(&str, &str); 3] = [("3", "Large (3 columns)"), ("5", "Medium (5 columns)"), ("8", "Small (8 columns)")];
const QUICK: [(&str, &str); 4] = [("view-styles", "View All Styles"), ("copy-svg", "Copy SVG"), ("copy-jsx", "Copy React (JSX)"), ("download-svg", "Download SVG")];
const FOLDER_COLORS: [&str; 7] = ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Magenta"];
const FOLDER_ICONS: [(&str, &str); 20] = [
    ("Folder", "Folder"),
    ("Star", "Star"),
    ("Heart", "Heart"),
    ("Bookmark", "Bookmark"),
    ("Tag", "Tag"),
    ("Box", "Box"),
    ("Document", "Document"),
    ("Code", "Code"),
    ("Globe", "Globe"),
    ("Person", "Person"),
    ("Building", "Building"),
    ("Cart", "Cart"),
    ("GameController", "Game"),
    ("Music", "Music"),
    ("Video", "Video"),
    ("Camera", "Camera"),
    ("Brush", "Brush"),
    ("Hammer", "Hammer"),
    ("Gear", "Gear"),
    ("LightBulb", "Lightning"),
];

/// What can be taken from a drawing: verb, title, heading and shortcut.
type Take = (&'static str, &'static str, &'static str, Option<(&'static [&'static str], &'static str)>);
const TAKES: [Take; 8] = [
    ("copy-svg", "Copy SVG", "Copy", None),
    ("paste", "Paste SVG", "Copy", None),
    ("copy-jsx", "Copy React (JSX)", "Copy", None),
    ("copy-png", "Copy PNG", "Copy", Some((&["cmd", "shift"], "c"))),
    ("copy-vue", "Copy Vue (SFC)", "Copy as Component", None),
    ("copy-svelte", "Copy Svelte", "Copy as Component", None),
    ("download-svg", "Download SVG", "Download", Some((&["cmd"], "s"))),
    ("download-png", "Download PNG", "Download", Some((&["cmd", "shift"], "s"))),
];

/// A value of a list, or `otherwise` when it is not in it.
fn pick<'a>(list: &[(&'a str, &'a str)], value: &str, otherwise: (&'a str, &'a str)) -> (&'a str, &'a str) {
    list.iter().find(|(known, _)| *known == value).copied().unwrap_or(otherwise)
}

fn color_name(value: &str) -> &'static str {
    COLORS.iter().find(|(known, ..)| *known == value).map_or("Auto", |(_, name, _)| name)
}

/// Settings that were changed in the extension win over those of its settings page.
fn look(payload: &Value, stored: &Value) -> Value {
    let first = |name: &str, preference: &str, good: &dyn Fn(&str) -> bool, otherwise: &str| {
        let values = [stored[name].as_str(), payload["preferences"][preference].as_str()];
        values.into_iter().flatten().find(|value| good(value)).unwrap_or(otherwise).to_owned()
    };
    let quick = |value: &str| QUICK.iter().any(|(known, _)| *known == value);
    let recent = kit::array(&stored["recent"]).iter().filter(|query| !kit::show(query).is_empty()).take(RECENT).collect::<Vec<_>>();
    json!({
        "color": first("color", "defaultColor", &|value| COLORS.iter().any(|(known, ..)| *known == value), "auto"),
        "columns": first("gridSize", "gridSize", &|value| SIZES.iter().any(|(known, _)| *known == value), "8"),
        "quick": first("quickAction", "quickAction", &quick, "view-styles"),
        "own": stored["quickAction"].as_str().is_some_and(quick),
        "style": sets::known_style(&stored["previewStyle"]).unwrap_or(ALL_STYLES),
        "recent": recent,
        "key": kit::setting(payload, "apiKey").is_some(),
    })
}

async fn keep(ctx: &ExtensionContext, name: &'static str, value: Value) -> Result<(), String> {
    let change = move |store: &mut Value| {
        if !store.is_object() {
            *store = json!({});
        }
        store[name] = value;
        Ok(())
    };
    sdk::update_store(ctx, SETTINGS, change).await.map(|_| ())
}

/// Takes over the settings and folders, which every screen can change.
async fn refresh(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let stored = sdk::read_store(ctx, SETTINGS).await?;
    let folders = shelf::read(ctx).await?;
    screen["look"] = look(payload, &stored);
    let names = |folder: &Folder| folder.icons.iter().map(|icon| json!(icon.name)).collect::<Value>();
    let slim = |folder: &Folder| json!({"id": folder.id, "name": folder.name, "color": folder.color, "icon": folder.icon, "names": names(folder)});
    screen["folders"] = folders.iter().map(slim).collect();
    let shown = match text(screen, "kind") {
        "bookmarks" => folders.iter().find(|folder| stored["lastFolder"] == folder.id.as_str()).or(folders.first()),
        "browse" if text(screen, "query").is_empty() => folders.first(),
        _ => None,
    };
    if let Some(folder) = shown {
        screen["folder"] = json!(folder.id);
        screen["icons"] = json!(folder.icons);
    }
    Ok(())
}

fn icon_at(screen: &Value, index: &Value) -> Result<Icon, Fault> {
    let icon = index.as_u64().and_then(|index| kit::array(&screen["icons"]).get(usize::try_from(index).ok()?));
    icon.map(plain).ok_or_else(|| "This icon is not in the list any more".into())
}

/// The parts of an icon that are kept in a folder.
fn plain(icon: &Value) -> Icon {
    Icon { name: text(icon, "name").into(), svg: text(icon, "svg").into() }
}

fn picked(screen: &Value, icon: &Value) -> bool {
    kit::array(&screen["selected"]).contains(&icon["name"])
}

/// The icons an action is about: one of them, all selected ones, or all.
fn several(screen: &Value, which: &Value) -> Result<Vec<Icon>, Fault> {
    let icons = kit::array(&screen["icons"]).iter();
    match which.as_str() {
        Some("selected") => Ok(icons.filter(|icon| picked(screen, icon)).map(plain).collect()),
        Some("visible") => Ok(icons.map(plain).collect()),
        _ => Ok(vec![icon_at(screen, which)?]),
    }
}

/// The colour of "Auto" is the text colour of the system: extensions are not told about the theme of
/// the app.
async fn paint(color: &str) -> &str {
    match color {
        "auto" if dark().await => "#FFFFFF",
        "auto" => "#000000",
        color => color,
    }
}

async fn dark() -> bool {
    if cfg!(feature = "fixture-network") {
        return false;
    }
    let (program, arguments): (_, &[&str]) = if cfg!(windows) {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
        ("reg", &["query", key, "/v", "AppsUseLightTheme"])
    } else {
        ("/usr/bin/defaults", &["read", "-g", "AppleInterfaceStyle"])
    };
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(3), command.output()).await;
    let Ok(Ok(output)) = output else { return false };
    let words = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success() && words.split_whitespace().last().is_some_and(|word| matches!(word, "0x0" | "Dark"))
}

fn picture(svg: &str, color: &str, tooltip: &str) -> Value {
    match color {
        "auto" => kit::themed(&code::recolor(svg, "#000000"), &code::recolor(svg, "#FFFFFF"), tooltip),
        color => json!({"value": kit::svg_uri(&code::recolor(svg, color)), "tooltip": tooltip}),
    }
}

/// The name of files and components; icons of a certain style carry it.
fn file_name(icon: &Value) -> String {
    match text(icon, "style") {
        "" => text(icon, "name").into(),
        style => format!("{}-{style}", text(icon, "name")),
    }
}

// --- actions ----------------------------------------------------------------------------------

fn take(view: &mut View, what: &str, index: usize) -> Option<String> {
    let (verb, title, group, keys) = TAKES.iter().find(|(verb, ..)| *verb == what)?;
    if verb.ends_with("png") && !code::PNG {
        return None;
    }
    let id = kit::grouped_action(view, group, title, verb, json!(index));
    if let Some((modifiers, key)) = keys {
        kit::shortcut(view, modifiers, key);
    }
    Some(id)
}

/// Everything that can be taken from the drawing, except `first`, which has its place already.
fn takes(view: &mut View, index: usize, first: &str) -> Vec<String> {
    TAKES.iter().filter(|(verb, ..)| *verb != first).filter_map(|(verb, ..)| take(view, verb, index)).collect()
}

fn metadata(view: &mut View, icon: &Value) -> Vec<String> {
    let name = text(icon, "name");
    let copy = kit::grouped_action(view, "Metadata", "Copy Icon Name", "copy", json!({"text": name, "said": "Copied to Clipboard"}));
    let page = format!("https://hugeicons.com/icon/{}", sdk::encode_component(name));
    vec![copy, kit::grouped_action(view, "Metadata", "Open on Hugeicons", "open", page)]
}

/// Adding to a folder, or removing from it, for one icon.
fn folder_actions(screen: &Value, view: &mut View, index: usize, icon: &Value) -> Vec<String> {
    let mut ids = vec![];
    for folder in kit::array(&screen["folders"]) {
        let (id, name) = (text(folder, "id"), text(folder, "name"));
        let (title, verb) = if kit::array(&folder["names"]).contains(&icon["name"]) { (format!("Remove from {name}"), "remove") } else { (format!("Add to {name}"), "add") };
        ids.push(kit::grouped_action(view, "Folders", &title, verb, json!([id, index])));
    }
    ids.push(kit::grouped_action(view, "Folders", "Create New Folder", "new", json!(index)));
    ids
}

fn color_actions(screen: &Value, view: &mut View) -> Vec<String> {
    let current = text(&screen["look"], "color");
    let title = |value: &str, name: &str| if value == current { format!("{name} ✓") } else { name.to_owned() };
    COLORS.iter().map(|(value, name, _)| kit::grouped_action(view, "Icon Color", &title(value, name), "set", json!(["color", value]))).collect()
}

/// Actions for many icons. They are the same for every tile, so all tiles share them.
fn bulk_actions(screen: &Value, view: &mut View) -> Vec<String> {
    let all = kit::array(&screen["icons"]);
    let selected = all.iter().filter(|icon| picked(screen, icon)).count();
    let mut ids = vec![kit::grouped_action(view, "Bulk Select", "Select All Visible", "select", "all")];
    kit::shortcut(view, &["cmd", "shift"], "a");
    if selected > 0 {
        ids.push(kit::grouped_action(view, "Bulk Select", "Deselect All", "select", "none"));
        kit::shortcut(view, &["cmd", "shift"], "d");
    }
    for (which, count, word) in [("selected", selected, "Selected"), ("visible", all.len(), "Visible")] {
        if count == 0 {
            continue;
        }
        let group = format!("Add {count} {word} to...");
        for folder in kit::array(&screen["folders"]) {
            let title = format!("Add {count} {word} to {}", text(folder, "name"));
            ids.push(kit::grouped_action(view, &group, &title, "add", json!([folder["id"], which])));
        }
        ids.push(kit::grouped_action(view, &group, &format!("Create New Folder with {count} {word}"), "new", which));
    }
    ids
}

/// What can be done with the folder that is shown.
fn shelf_actions(screen: &Value, view: &mut View) -> Vec<String> {
    let id = text(screen, "folder");
    let mut ids = vec![kit::grouped_action(view, "Folder", "Create New Folder", "new", Value::Null)];
    ids.push(kit::grouped_action(view, "Folder", "Edit Folder", "edit", id));
    if id != FAVORITES {
        ids.push(kit::danger(view, "Delete Folder", "delete", id));
    }
    ids
}

// --- screens ----------------------------------------------------------------------------------

/// Tiles up to the size a view may have, and whether all of them fitted.
fn tiles<'a>(icons: impl Iterator<Item = (usize, &'a Value)>, color: &str, mut tile: impl FnMut(usize, &Value) -> Value) -> (Vec<Value>, bool) {
    let (mut size, mut tiles) = (0, vec![]);
    let copies = if color == "auto" { 2 } else { 1 };
    for (index, icon) in icons {
        size += text(icon, "svg").len() * 4 / 3 * copies + 900;
        if size > BUDGET {
            return (tiles, false);
        }
        tiles.push(tile(index, icon));
    }
    (tiles, true)
}

fn source_name(screen: &Value) -> &'static str {
    match (screen["look"]["key"] == true, screen["refused"] == true) {
        (true, true) => "Free (your API key was refused)",
        (true, false) => "Pro",
        _ => "Free",
    }
}

fn browse(screen: &Value, view: &mut View) -> (String, Value) {
    let look = &screen["look"];
    let (query, color, quick, style) = (text(screen, "query").trim(), text(look, "color"), text(look, "quick"), text(look, "style"));
    let icons = kit::array(&screen["icons"]);
    let colors = color_actions(screen, view);
    let bulk = if query.is_empty() || icons.is_empty() { vec![] } else { bulk_actions(screen, view) };
    let tile = |index: usize, icon: &Value| {
        let styles = view.action("View All Styles", "push", json!({"kind": "styles", "grid": true, "icon": icon["name"]}));
        let mut ids: Vec<String> = take(view, quick, index).into_iter().chain([styles]).collect();
        ids.extend(takes(view, index, quick));
        ids.extend(metadata(view, icon));
        ids.extend(folder_actions(screen, view, index, icon));
        let chosen = picked(screen, icon);
        if !bulk.is_empty() {
            ids.push(kit::grouped_action(view, "Bulk Select", if chosen { "Deselect Icon" } else { "Select Icon" }, "select", json!(index)));
            kit::shortcut(view, &["cmd"], "d");
        }
        ids.extend(bulk.iter().chain(&colors).cloned());
        let folder = kit::array(&screen["folders"]).iter().find(|folder| kit::array(&folder["names"]).contains(&icon["name"]));
        let notes = [if chosen { "✓ Selected" } else { "" }, text(icon, "category"), folder.map_or("", |folder| text(folder, "name"))];
        let notes: Vec<&str> = notes.into_iter().filter(|note| !note.is_empty()).collect();
        let name = text(icon, "name");
        kit::tile(name, name, &notes.join(" • "), picture(text(icon, "svg"), color, &sets::tooltip(icon)), ids)
    };
    let (tiles, whole) = tiles(icons.iter().enumerate(), color, tile);
    let (source, color) = (source_name(screen), color_name(color));
    let children = if !tiles.is_empty() && query.is_empty() {
        vec![kit::section("Favorites", &format!("{color} • {source}"), tiles)]
    } else if !tiles.is_empty() {
        let mut about = vec![source.to_owned(), color.into(), sets::style_title(style).into(), format!("{} loaded", icons.len())];
        let selected = icons.iter().filter(|icon| picked(screen, icon)).count();
        if selected > 0 {
            about.push(format!("{selected} selected"));
        }
        if kit::count(&screen["pages"]) > 1 {
            about.push(format!("Source page {} of {}", kit::count(&screen["page"]), kit::count(&screen["pages"])));
        }
        vec![kit::section("Search Results", &about.join(" • "), tiles)]
    } else {
        vec![nothing_found(screen, query, style, view)]
    };
    let placeholder = if source == "Pro" { "Search Hugeicons by name, tag, or category..." } else { "Search free Hugeicons by name..." };
    let props = kit::props(screen, placeholder, whole && screen["more"] == true && !query.is_empty());
    ("Browse Hugeicons".into(), kit::collection(screen, children, sized(props, text(look, "columns"))))
}

fn nothing_found(screen: &Value, query: &str, style: &str, view: &mut View) -> Value {
    let free = source_name(screen) != "Pro";
    let ids = if free { vec![view.action("Open Extension Settings", "settings", Value::Null)] } else { vec![] };
    let (title, message) = if query.is_empty() {
        let message = if free {
            "Type to search the free icons. With your own Hugeicons key in the settings of this extension you also get the Pro icons and all styles."
        } else {
            "Type to search. The menu beside the search field chooses one of the styles."
        };
        ("Search Hugeicons".to_owned(), message)
    } else if free && ![ALL_STYLES, sets::FREE_STYLE].contains(&style) {
        (format!("No {} Icons Found", sets::style_title(style)), "This style is a part of Hugeicons Pro. Add your key in the settings, or choose All Styles or Stroke Rounded in the menu.")
    } else if style != ALL_STYLES {
        (format!("No {} Icons Found", sets::style_title(style)), "Try another word, or choose another style in the menu.")
    } else {
        ("No Icons Found".to_owned(), "Try another word, or one of the recent searches in the menu.")
    };
    kit::nothing(screen, &title, message, &ids)
}

fn sized(props: Value, columns: &str) -> Value {
    kit::also(kit::also(props, "columns", columns.parse::<u8>().unwrap_or(8)), "inset", "large")
}

fn styles(screen: &Value, view: &mut View) -> (String, Value) {
    let color = text(&screen["look"], "color");
    let icons = kit::array(&screen["icons"]);
    let colors = color_actions(screen, view);
    let mut sections = vec![];
    for (group, names) in sets::GROUPS {
        let own = icons.iter().enumerate().filter(|(_, icon)| names.iter().any(|(style, _)| icon["style"] == *style));
        let tile = |index: usize, icon: &Value| {
            let title = sets::style_title(text(icon, "style"));
            let similar: Vec<&str> = kit::array(&icon["similar"]).iter().filter_map(Value::as_str).map(sets::style_title).collect();
            let mut tooltip = format!("{} • {title}", text(icon, "name"));
            if !similar.is_empty() {
                tooltip.push_str(&format!("\nLooks the same: {}", similar.join(", ")));
            }
            let mut ids = vec![view.action("View Large Preview", "preview", json!(index))];
            ids.extend(takes(view, index, ""));
            ids.extend(metadata(view, icon));
            ids.extend(folder_actions(screen, view, index, icon));
            ids.extend(colors.iter().cloned());
            let subtitle = if similar.is_empty() { String::new() } else { format!("+{} similar", similar.len()) };
            kit::tile(text(icon, "style"), title, &subtitle, picture(text(icon, "svg"), color, &tooltip), ids)
        };
        let (tiles, _) = tiles(own, color, tile);
        if !tiles.is_empty() {
            sections.push(kit::section(group, &kit::plural(tiles.len(), "unique style"), tiles));
        }
    }
    if sections.is_empty() {
        sections.push(kit::nothing(screen, "No Styles Found", "Hugeicons has no drawing of this icon that you can use.", &[]));
    }
    let title = format!("{} • {} • {}", text(screen, "icon"), color_name(color), kit::plural(icons.len(), "unique style"));
    (title, kit::collection(screen, sections, json!({"columns": 5, "inset": "large"})))
}

fn preview(screen: &Value, view: &mut View) -> (String, Value) {
    let icon = &screen["icons"][0];
    let (name, style, color) = (text(icon, "name"), text(icon, "style"), text(&screen["look"], "color"));
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(name));
    let mut title = name.to_owned();
    if !style.is_empty() {
        markdown.push_str(&format!("## Style: {}\n\n", sets::style_title(style)));
        title = format!("{name} • {}", sets::style_title(style));
    }
    // A page has one picture for both themes, so "Auto" is shown in a grey that both can show.
    let shown = code::recolor(text(icon, "svg"), if color == "auto" { "#808080" } else { color });
    markdown.push_str(&format!("![{}]({}?raycast-width=200&raycast-height=200)\n\n**Color:** {}", ui::escape_markdown(name), kit::svg_uri(&shown), color_name(color)));
    let mut ids = takes(view, 0, "");
    if !style.is_empty() {
        ids.extend(metadata(view, icon));
        ids.extend(folder_actions(screen, view, 0, icon));
    }
    ids.extend(color_actions(screen, view));
    (title, kit::detail(&markdown, vec![], ids))
}

fn folder_of(screen: &Value) -> &Value {
    let folders = kit::array(&screen["folders"]);
    folders.iter().find(|folder| folder["id"] == screen["folder"]).or(folders.first()).unwrap_or(&Value::Null)
}

fn bookmarks(screen: &Value, view: &mut View) -> (String, Value) {
    let (look, folder) = (&screen["look"], folder_of(screen));
    let (color, name) = (text(look, "color"), text(folder, "name"));
    let query = text(screen, "query").trim().to_lowercase();
    let icons = kit::array(&screen["icons"]);
    let own = shelf_actions(screen, view);
    let colors = color_actions(screen, view);
    let found: Vec<(usize, &Value)> = icons.iter().enumerate().filter(|(_, icon)| text(icon, "name").to_lowercase().contains(&query)).collect();
    let tile = |index: usize, icon: &Value| {
        let mut ids = vec![view.action("View Large Preview", "preview", json!(index))];
        ids.extend(takes(view, index, ""));
        ids.push(kit::danger(view, "Remove from Folder", "discard", json!(index)));
        for other in kit::array(&screen["folders"]).iter().filter(|other| other["id"] != folder["id"]) {
            ids.push(kit::grouped_action(view, "Move to...", &format!("Move to {}", text(other, "name")), "move", json!([other["id"], index])));
        }
        ids.extend(own.iter().chain(&colors).cloned());
        kit::tile(text(icon, "name"), text(icon, "name"), "", picture(text(icon, "svg"), color, text(icon, "name")), ids)
    };
    let (tiles, whole) = tiles(found.iter().copied(), color, tile);
    let child = if icons.is_empty() {
        kit::nothing(screen, &format!("No icons in {name}"), "Add icons to this folder in the command Browse Hugeicons.", &own)
    } else if tiles.is_empty() {
        kit::nothing(screen, "No Matches Found", "Try another word.", &own)
    } else {
        let rest = if whole { "" } else { "Type a name to see the others" };
        kit::section(&format!("{name} ({}) • {}", found.len(), color_name(color)), rest, tiles)
    };
    let props = kit::props(screen, &format!("Search in {name}..."), false);
    ("Bookmarks".into(), kit::collection(screen, vec![child], sized(props, text(look, "columns"))))
}

/// The form for a new folder, or for the one in `screen["folder"]`.
fn folder_form(screen: &Value, view: &mut View) -> (String, Value) {
    let editing = screen["folder"].is_string();
    let old = if editing { folder_of(screen) } else { &Value::Null };
    let (title, button) = if editing { ("Edit Bookmark Folder", "Save Changes") } else { ("Create Bookmark Folder", "Create Folder") };
    let mut ids = vec![view.submit(button, "save", Value::Null)];
    if editing && screen["folder"] != FAVORITES {
        ids.push(kit::danger(view, "Delete Folder", "delete", screen["folder"].clone()));
    }
    let choose = |id: &str, title: &str, options: Vec<(&str, &str)>, otherwise: &str| {
        let value = old[id].as_str().filter(|value| options.iter().any(|(known, _)| known == value)).unwrap_or(otherwise);
        let mut node = kit::field("Dropdown", id, title, screen, json!({"defaultValue": value}));
        node["children"] = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
        node
    };
    let fields = vec![
        kit::field("TextField", "name", "Folder Name", screen, json!({"placeholder": "My Icons", "defaultValue": text(old, "name")})),
        choose("icon", "Folder Icon", FOLDER_ICONS.to_vec(), "Folder"),
        choose("color", "Folder Color", FOLDER_COLORS.iter().map(|color| (*color, *color)).collect(), "Blue"),
    ];
    (title.into(), ui::node("Form", json!({"actionIds": ids}), fields))
}

/// Folders of the original have many icons; the app draws some and writes the others as letters.
fn folder_icon(folder: &Value) -> Value {
    kit::icon(&text(folder, "icon").to_lowercase(), text(folder, "color"))
}

fn preferences(screen: &Value, view: &mut View) -> (String, Value) {
    let look = &screen["look"];
    let options = |view: &mut View, name: &str, group: &str, list: Vec<(&str, &str)>, current: &str| -> Vec<String> {
        let title = |value: &str, title: &str| if value == current { format!("{title} ✓") } else { title.to_owned() };
        list.into_iter().map(|(value, name_)| kit::grouped_action(view, group, &title(value, name_), "set", json!([name, value]))).collect()
    };
    let (size, color, quick) = (text(look, "columns"), text(look, "color"), text(look, "quick"));
    let colors: Vec<(&str, &str)> = COLORS.iter().map(|(value, name, _)| (*value, *name)).collect();
    let tint = COLORS.iter().find(|(known, ..)| *known == color).map_or("PrimaryText", |(.., tint)| tint);
    let size_ids = options(view, "gridSize", "Select Grid Size", SIZES.to_vec(), size);
    let color_ids = options(view, "color", "Select Color", colors, color);
    let mut quick_ids = options(view, "quickAction", "Select Primary Action", QUICK.to_vec(), quick);
    if look["own"] == true {
        quick_ids.push(view.action("Use Extension Default", "set", json!(["quickAction", null])));
    }
    let settings = view.action("Open Extension Settings", "settings", Value::Null);
    quick_ids.push(settings.clone());
    let new = view.action("Create New Folder", "new", Value::Null);
    let mut folders = vec![kit::row("new", "Create New Folder", "", kit::icon("plus", "PrimaryText"), &[], vec![new])];
    for folder in kit::array(&screen["folders"]) {
        let id = text(folder, "id");
        let ids = if id == FAVORITES { vec![] } else { vec![kit::danger(view, "Delete Folder", "delete", id)] };
        folders.push(kit::row(id, text(folder, "name"), &kit::plural(kit::array(&folder["names"]).len(), "icon"), folder_icon(folder), &[], ids));
    }
    let owner = if look["own"] == true { "Managed Here" } else { "Extension Default" };
    let key = if look["key"] == true { "Your key is set" } else { "Not set: only the free icons" };
    let sections = vec![
        ui::section(
            "Display",
            vec![
                kit::row("size", "Grid Size", pick(&SIZES, size, SIZES[2]).1, kit::icon("square", "PrimaryText"), &[], size_ids),
                kit::row("color", "Default Icon Color", color_name(color), kit::icon("circle", tint), &[], color_ids),
            ],
        ),
        ui::section("Search", vec![kit::row("quick", "Primary Search Action", pick(&QUICK, quick, QUICK[0]).1, kit::icon("arrow-right", "PrimaryText"), &[owner.into()], quick_ids)]),
        ui::section("Bookmarks", folders),
        ui::section("Account", vec![kit::row("key", "API Key", key, kit::icon("person", "PrimaryText"), &["Extension Settings".into()], vec![settings])]),
    ];
    ("Configure Hugeicons".into(), ui::node("List", json!({"searchBarPlaceholder": "Search settings"}), sections))
}

// --- work -------------------------------------------------------------------------------------

/// Pro first, if there is a key. A key that is refused leads to the free set, and the screen says so.
async fn find(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let query = text(screen, "query").trim().to_owned();
    if query.is_empty() {
        screen["more"] = json!(false);
        return Ok(());
    }
    let appending = screen["appending"] == true;
    let old = if appending { kit::array(&screen["icons"]).to_vec() } else { vec![] };
    let style = text(&screen["look"], "style").to_owned();
    let question = || sets::Question {
        query: &query,
        style: &style,
        page: if appending { kit::count(&screen["page"]) + 1 } else { 1 },
        known: old.iter().map(|icon| text(icon, "name").to_owned()).collect(),
    };
    let has_key = kit::setting(payload, "apiKey").is_some();
    let mut refused = appending && screen["refused"] == true;
    let mut answer = None;
    if has_key && !refused {
        // A key with letters that no header can carry is wrong as well.
        answer = match kit::key(payload, "apiKey") {
            Some(key) => match sets::pro_page(key, question()).await {
                Err(fault) if matches!(fault.status, 401 | 403) => None,
                answer => Some(answer?),
            },
            None => None,
        };
        refused = answer.is_none();
    }
    let page = match answer {
        Some(page) => page,
        None => sets::free_page(ctx.paths.data_dir.clone(), question()).await?,
    };
    let (any, at, pages) = (page.any, page.page, page.pages);
    let mut icons = old;
    icons.extend(page.icons);
    // Icons that were selected stay selected while the search is the same.
    let same = screen["searched"] == query.as_str();
    let selected: Vec<Value> = kit::array(&screen["selected"]).iter().filter(|name| same && icons.iter().any(|icon| icon["name"] == **name)).cloned().collect();
    screen["selected"] = json!(selected);
    screen["searched"] = json!(query);
    screen["refused"] = json!(refused);
    screen["more"] = json!(at < pages && icons.len() < MOST);
    screen["icons"] = Value::Array(icons);
    (screen["page"], screen["pages"]) = (json!(at), json!(pages));
    if any && !appending {
        let spelled = |query: &str| query.to_lowercase().replace(['-', '_'], " ");
        let others = kit::array(&screen["look"]["recent"]).iter().filter(|known| spelled(known.as_str().unwrap_or_default()) != spelled(&query)).cloned();
        let recent: Value = std::iter::once(json!(query)).chain(others).take(RECENT).collect();
        // The search itself worked; its place in the menu is not worth an error.
        if keep(ctx, "recent", recent.clone()).await.is_ok() {
            screen["look"]["recent"] = recent;
        }
    }
    Ok(())
}

/// All styles of one icon. Styles that look the same are shown once.
async fn find_styles(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let name = text(screen, "icon").to_owned();
    let found = match kit::key(payload, "apiKey") {
        Some(key) => match sets::pro_styles(key, &name).await {
            Err(fault) if matches!(fault.status, 401 | 403) => None,
            answer => Some(answer?),
        },
        None => None,
    };
    let found = match found {
        Some(found) => found,
        None => sets::free_svg(ctx.paths.data_dir.clone(), &name).await?.map(|svg| (sets::FREE_STYLE, svg)).into_iter().collect(),
    };
    let mut unique: Vec<(String, &str, String, Vec<&str>)> = vec![];
    for (style, svg) in found {
        let print = code::fingerprint(&svg);
        match unique.iter_mut().find(|(known, ..)| *known == print) {
            Some((.., similar)) => similar.push(style),
            None => unique.push((print, style, svg, vec![])),
        }
    }
    screen["icons"] = unique.into_iter().map(|(_, style, svg, similar)| json!({"name": name, "style": style, "svg": svg, "similar": similar})).collect();
    Ok(())
}

async fn deliver(ctx: &ExtensionContext, screen: &Value, what: &str, index: &Value) -> Result<After, Fault> {
    let icon = icon_at(screen, index)?;
    let name = file_name(&json!({"name": icon.name, "style": screen["icons"][kit::count(index)]["style"]}));
    let color = paint(text(&screen["look"], "color")).await;
    let svg = icon.svg.as_str();
    let (copied, said) = match what {
        "copy-svg" => (code::recolor(svg, color), "SVG"),
        "copy-jsx" => (code::jsx(svg, &name, color), "React JSX"),
        "copy-vue" => (code::vue(svg, &name, color), "Vue SFC"),
        "copy-svelte" => (code::svelte(svg, color), "Svelte"),
        "paste" => {
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": code::recolor(svg, color)})).await?;
            ui::checked(reply, "Tezbar could not paste the text")?;
            return Ok(After::Said(format!("Pasted {name} as SVG")));
        }
        "download-svg" => {
            let saved = files::download(&name, "svg", code::recolor(svg, color).into_bytes()).await?;
            return Ok(After::Said(format!("Saved to Downloads/{saved}")));
        }
        _ => {
            let image = code::png(&ctx.paths.temp_dir, &code::recolor(svg, color)).await?;
            if what == "copy-png" {
                let reply = ctx.host("host.clipboard.writeImage", json!({"path": image.to_string_lossy()})).await?;
                ui::checked(reply, "Tezbar could not copy the image")?;
                return Ok(After::Said("PNG copied to clipboard".into()));
            }
            let bytes = files::blocking(move || std::fs::read(&image).map_err(|error| format!("The image could not be read: {error}"))).await?;
            let saved = files::download(&name, "png", bytes).await?;
            return Ok(After::Said(format!("Saved to Downloads/{saved}")));
        }
    };
    kit::copy_text(ctx, &copied).await?;
    Ok(After::Said(format!("Copied {name} as {said}")))
}

async fn add(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, data: &Value) -> Result<After, Fault> {
    let icons = several(screen, &data[1])?;
    let (one, chosen) = (data[1].is_number(), data[1] == "selected");
    let (folder, added) = shelf::add(ctx, kit::show(&data[0]), icons).await?;
    refresh(ctx, payload, screen).await?;
    match (added, one) {
        (0, true) => Err(Fault::titled(&format!("Already in {folder}"), "")),
        (0, false) => Err(Fault::titled("Nothing New", format!("All these icons are already in {folder}."))),
        (_, true) => Ok(After::Said(format!("Added to {folder}"))),
        _ => {
            if chosen {
                screen["selected"] = json!([]);
            }
            Ok(After::Said(format!("Added {} to {folder}", kit::plural(added, "icon"))))
        }
    }
}

async fn delete_folder(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, id: &str) -> Result<After, Fault> {
    let folder = kit::array(&screen["folders"]).iter().find(|folder| folder["id"] == id).cloned().ok_or("This folder does not exist any more")?;
    let icons = kit::plural(kit::array(&folder["names"]).len(), "icon");
    let question = format!("“{}” and its {icons} will be removed from your bookmarks.", text(&folder, "name"));
    if !kit::confirm(ctx, "Delete Folder", &question, "Delete").await? {
        return Ok(After::Redraw);
    }
    shelf::delete(ctx, id.into()).await?;
    if screen["kind"] == "folder" {
        return Ok(After::Return("Folder deleted".into()));
    }
    refresh(ctx, payload, screen).await?;
    Ok(After::Said("Folder deleted".into()))
}

async fn save_folder(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let form = &payload["formValues"];
    let icon = pick(&FOLDER_ICONS, text(form, "icon"), FOLDER_ICONS[0]).0;
    let color = FOLDER_COLORS.iter().find(|color| form["color"] == **color).copied().unwrap_or("Blue");
    let label = Label { name: text(form, "name").into(), color: color.into(), icon: icon.into() };
    if let Some(id) = screen["folder"].as_str() {
        let saved = shelf::update(ctx, id.into(), label).await;
        let name = saved.map_err(|error| kit::invalid(screen, payload, "name", &error))?;
        return Ok(After::Return(format!("Updated \"{name}\" folder")));
    }
    let icons: Vec<Icon> = kit::array(&screen["icons"]).iter().map(plain).collect();
    let first = icons.first().map(|icon| icon.name.clone()).unwrap_or_default();
    let count = icons.len();
    let saved = shelf::create(ctx, label, icons).await;
    let name = saved.map_err(|error| kit::invalid(screen, payload, "name", &error))?;
    let said = match count {
        0 => format!("Created \"{name}\" folder"),
        1 => format!("Created \"{name}\" and added \"{first}\""),
        _ => format!("Created \"{name}\" and added {count} icons"),
    };
    // The command that only makes a folder is finished now.
    Ok(if screen["alone"] == true { After::Left(said) } else { After::Return(said) })
}

/// A choice in the settings screen or in the colours of an icon.
async fn set(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, data: &Value) -> Result<After, Fault> {
    let value = data[1].as_str().unwrap_or_default().to_owned();
    let (name, said) = match data[0].as_str() {
        Some("gridSize") => ("gridSize", format!("Grid size: {}", pick(&SIZES, &value, SIZES[2]).1)),
        Some("quickAction") => ("quickAction", format!("Primary action: {}", pick(&QUICK, &value, QUICK[0]).1)),
        _ if screen["kind"] == "preferences" => ("color", format!("Default color: {}", color_name(&value))),
        _ => ("color", format!("Color: {}", color_name(&value))),
    };
    keep(ctx, name, data[1].clone()).await?;
    refresh(ctx, payload, screen).await?;
    // Without a choice of its own the extension uses the one from its settings page.
    let own = data[1].is_null().then(|| format!("Primary action: {}", pick(&QUICK, text(&screen["look"], "quick"), QUICK[0]).1));
    Ok(After::Said(own.unwrap_or(said)))
}

struct Hugeicons;

impl App for Hugeicons {
    fn home(&self, command: &str, _: &Value) -> Value {
        match command {
            "bookmarks" => json!({"kind": "bookmarks", "grid": true, "search": "here", "query": ""}),
            "preferences" => json!({"kind": "preferences"}),
            "create-folder" => json!({"kind": "folder", "alone": true}),
            _ => json!({"kind": "browse", "grid": true, "search": "remote", "query": ""}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        refresh(ctx, payload, screen).await?;
        match text(screen, "kind") {
            "browse" => find(ctx, payload, screen).await,
            "styles" => find_styles(ctx, payload, screen).await,
            _ => Ok(()),
        }
    }

    async fn resume(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        refresh(ctx, payload, screen).await
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let look = &screen["look"];
        if screen["kind"] == "bookmarks" {
            let entry = |folder: &Value| (text(folder, "id").to_owned(), format!("{} ({})", text(folder, "name"), kit::array(&folder["names"]).len()));
            let folders = kit::array(&screen["folders"]).iter().map(entry).collect();
            return Some(kit::menu(view, "Bookmark Folder", text(screen, "folder"), "open-folder", &[("Folders", folders)]));
        }
        if screen["kind"] != "browse" {
            return None;
        }
        let entry = |(style, title): &(&str, &str)| (format!("style:{style}"), (*title).to_owned());
        let mut groups = vec![("All Styles", vec![entry(&(ALL_STYLES, "All Styles"))])];
        groups.extend(sets::GROUPS.iter().map(|(group, styles)| (*group, styles.iter().map(entry).collect())));
        let recent = kit::array(&look["recent"]).iter().filter_map(Value::as_str);
        groups.push(("Recent Searches", recent.map(|query| (format!("recent:{query}"), query.to_owned())).collect()));
        let style = look["style"].as_str().unwrap_or(ALL_STYLES);
        Some(kit::menu(view, "Search Style and Recent Searches", &format!("style:{style}"), "menu", &groups))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "styles" => styles(screen, view),
            "preview" => preview(screen, view),
            "bookmarks" => bookmarks(screen, view),
            "folder" => folder_form(screen, view),
            "preferences" => preferences(screen, view),
            _ => browse(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "menu" => match kit::chosen(payload).split_once(':') {
                Some(("recent", query)) => {
                    screen["query"] = json!(ui::clean_line(query, 1000));
                    Ok(After::Reload)
                }
                Some((_, style)) => {
                    keep(ctx, "previewStyle", json!(style)).await?;
                    Ok(After::Reload)
                }
                None => Ok(After::Redraw),
            },
            "open-folder" => {
                keep(ctx, "lastFolder", json!(kit::chosen(payload))).await?;
                refresh(ctx, payload, screen).await?;
                Ok(After::Redraw)
            }
            "preview" => {
                let icon = icon_at(screen, &data)?;
                let style = &screen["icons"][kit::count(&data)]["style"];
                Ok(After::Push(json!({"kind": "preview", "icons": [{"name": icon.name, "svg": icon.svg, "style": style}]})))
            }
            "set" => set(ctx, payload, screen, &data).await,
            "add" => add(ctx, payload, screen, &data).await,
            "remove" => {
                let icon = icon_at(screen, &data[1])?;
                shelf::remove(ctx, kit::show(&data[0]), icon.name).await?;
                refresh(ctx, payload, screen).await?;
                Ok(After::Said("Removed from folder".into()))
            }
            "discard" => {
                let icon = icon_at(screen, &data)?;
                let question = format!("“{}” will be removed from “{}”.", icon.name, text(folder_of(screen), "name"));
                if !kit::confirm(ctx, "Remove Icon", &question, "Remove").await? {
                    return Ok(After::Redraw);
                }
                shelf::remove(ctx, text(screen, "folder").into(), icon.name).await?;
                refresh(ctx, payload, screen).await?;
                Ok(After::Said("Removed from folder".into()))
            }
            "move" => {
                let icon = icon_at(screen, &data[1])?;
                let name = shelf::relocate(ctx, text(screen, "folder").into(), kit::show(&data[0]), icon).await?;
                refresh(ctx, payload, screen).await?;
                Ok(After::Said(format!("Moved to {name}")))
            }
            "new" => {
                let icons = if data.is_null() { vec![] } else { several(screen, &data)? };
                Ok(After::Push(json!({"kind": "folder", "icons": icons})))
            }
            "edit" => Ok(After::Push(json!({"kind": "folder", "folder": data}))),
            "delete" => delete_folder(ctx, payload, screen, data.as_str().unwrap_or_default()).await,
            "save" => save_folder(ctx, payload, screen).await,
            "select" => {
                let names: Vec<Value> = kit::array(&screen["icons"]).iter().map(|icon| icon["name"].clone()).collect();
                let mut selected: Vec<Value> = kit::array(&screen["selected"]).to_vec();
                match data.as_str() {
                    Some("all") => selected = names,
                    Some(_) => selected.clear(),
                    None => {
                        let name = json!(icon_at(screen, &data)?.name);
                        let before = selected.len();
                        selected.retain(|known| *known != name);
                        if selected.len() == before {
                            selected.push(name);
                        }
                    }
                }
                let unique: BTreeSet<String> = selected.iter().map(kit::show).collect();
                screen["selected"] = json!(unique);
                Ok(After::Redraw)
            }
            _ => deliver(ctx, screen, verb, &data).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Hugeicons, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_of_the_extension_win() {
        let payload = json!({"preferences": {"gridSize": "5", "defaultColor": "#FF3B30", "quickAction": "copy-svg", "apiKey": "k"}});
        let own = look(&payload, &json!({"gridSize": "3", "color": "pink", "previewStyle": "bulk", "recent": ["a", 5, ""]}));
        assert_eq!((text(&own, "columns"), text(&own, "color"), text(&own, "quick"), text(&own, "style")), ("3", "#FF3B30", "copy-svg", "bulk-rounded"));
        assert_eq!((&own["own"], &own["key"]), (&json!(false), &json!(true)));
        let plain = look(&json!({}), &json!({}));
        assert_eq!((text(&plain, "columns"), text(&plain, "color"), text(&plain, "quick"), text(&plain, "style")), ("8", "auto", "view-styles", "default"));
    }

    #[test]
    fn large_folders_stop_at_the_size_of_a_view() {
        let icons: Vec<Value> = (0..2000).map(|n| json!({"name": n.to_string(), "svg": "x".repeat(3000)})).collect();
        let (shown, whole) = tiles(icons.iter().enumerate(), "auto", |index, _| json!(index));
        assert!(!whole && shown.len() > 100 && shown.len() < 400, "{}", shown.len());
        assert!(tiles(icons.iter().take(5).enumerate(), "#FFFFFF", |index, _| json!(index)).1);
    }

    #[test]
    fn files_carry_their_style() {
        assert_eq!(file_name(&json!({"name": "home", "style": "solid-sharp"})), "home-solid-sharp");
        assert_eq!(file_name(&json!({"name": "home", "style": null})), "home");
    }

    #[test]
    fn a_stale_place_is_no_icon() {
        let screen = json!({"icons": [{"name": "a", "svg": "s"}], "selected": ["a", "gone"]});
        assert!(icon_at(&screen, &json!(1)).is_err() && icon_at(&screen, &json!("x")).is_err() && icon_at(&screen, &json!(-1)).is_err());
        assert_eq!(several(&screen, &json!("selected")).unwrap().len(), 1);
    }
}
