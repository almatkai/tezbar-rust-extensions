//! Remix Icon: 3,000 icons in 20 categories, copied as SVG, component, address or webfont code.
//!
//! The catalogue and the drawings (release 4.8.0, Apache License 2.0) come from the files of the
//! original extension, one category at a time, and stay in the folder of this extension.
use crate::{
    files::{self, Public},
    kit::{self, text, After, App, Fault, View, BUDGET, INK, UPSTREAM},
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "icons";
const RECENT: usize = 8;
/// Tiles that are added at a time.
const PAGE: usize = 96;
const CDN: &str = r#"<link href="https://cdn.jsdelivr.net/npm/remixicon@4.8.0/fonts/remixicon.css" rel="stylesheet"/>"#;

/// Everything that is drawn has both parts: the category, whose file has the drawing, and the name.
#[derive(Clone, PartialEq, Debug)]
struct Icon {
    /// The heading it is under: its category, or "Recent".
    group: String,
    category: String,
    name: String,
}

fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() < 80 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Categories become a part of an address and of a file name.
fn category(name: &str) -> bool {
    !name.is_empty() && name.len() < 80 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b" &-".contains(&b))
}

fn catalogue(raw: &str) -> Vec<(String, Vec<String>)> {
    let raw: Value = serde_json::from_str(raw).unwrap_or_default();
    let group = |group: &Value| {
        let names: Vec<String> = kit::array(&group["icons"]).iter().filter_map(Value::as_str).filter(|name| plain(name)).map(str::to_owned).collect();
        (text(group, "name").to_owned(), names)
    };
    kit::array(&raw["categories"]).iter().map(group).filter(|(name, icons)| category(name) && !icons.is_empty()).collect()
}

fn drawings(raw: &str) -> Map<String, Value> {
    match serde_json::from_str(raw) {
        Ok(Value::Object(drawings)) if drawings.values().any(|svg| svg.as_str().is_some_and(|svg| svg.starts_with("<svg"))) => drawings,
        _ => Map::new(),
    }
}

async fn fetch(ctx: &ExtensionContext, path: &str, name: String, good: fn(&str) -> bool) -> Result<String, Fault> {
    let source = Public { name, url: format!("{UPSTREAM}/remix-icon/assets/{path}"), limit: 4 << 20, good };
    files::public(&ctx.paths.data_dir, &source).await
}

async fn drawings_of(ctx: &ExtensionContext, category: &str) -> Result<Map<String, Value>, Fault> {
    let path = format!("icons-compressed/{}.json", sdk::encode_component(category));
    let raw = fetch(ctx, &path, format!("icons-{}.json", category.replace([' ', '&'], "_")), |raw| !drawings(raw).is_empty()).await?;
    Ok(drawings(&raw))
}

fn recent(store: &Value) -> Vec<Icon> {
    let icon = |icon: &Value| Icon { group: "Recent".into(), category: text(icon, "category").into(), name: text(icon, "name").into() };
    kit::array(&store["recent"]).iter().map(icon).filter(|icon| category(&icon.category) && plain(&icon.name)).take(RECENT).collect()
}

/// The icons that the menu and the search leave, in the order of the catalogue.
fn select(groups: &[(String, Vec<String>)], recent: &[Icon], chosen: &str, query: &str) -> Vec<Icon> {
    let mut icons: Vec<Icon> = if matches!(chosen, "All" | "Recent") { recent.to_vec() } else { vec![] };
    if chosen != "Recent" {
        for (group, names) in groups.iter().filter(|(group, _)| chosen == "All" || group == chosen) {
            icons.extend(names.iter().map(|name| Icon { group: group.clone(), category: group.clone(), name: name.clone() }));
        }
    }
    let query = query.to_lowercase();
    icons.retain(|icon| icon.name.to_lowercase().contains(&query));
    icons
}

fn component(name: &str) -> String {
    let mut out = String::from("Ri");
    let mut upper = true;
    for letter in name.chars() {
        match letter {
            '-' | '_' => upper = true,
            _ if upper => {
                out.extend(letter.to_uppercase());
                upper = false;
            }
            _ => out.push(letter),
        }
    }
    out
}

struct Remix;

impl App for Remix {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"grid": true, "search": "remote", "query": "", "pages": 1})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        self.resume(ctx, payload, screen).await?;
        let raw = fetch(ctx, "catalogue.json", "catalogue.json".into(), |raw| !catalogue(raw).is_empty()).await?;
        let groups = catalogue(&raw);
        screen["groups"] = groups.iter().map(|(name, _)| json!(name)).collect();
        let pages = if screen["appending"] == true { kit::count(&screen["pages"]) + 1 } else { 1 };
        let found = select(&groups, &recent(screen), selected(screen), text(screen, "query"));
        let wanted: Vec<&Icon> = found.iter().take(pages * PAGE).collect();
        let categories: BTreeSet<&str> = wanted.iter().map(|icon| icon.category.as_str()).collect();
        let mut files = BTreeMap::new();
        for category in categories {
            files.insert(category, drawings_of(ctx, category).await?);
        }
        let (mut size, mut shown) = (0, vec![]);
        for icon in &wanted {
            // An icon that the original cannot draw is left out there too.
            let Some(svg) = files.get(icon.category.as_str()).and_then(|file| file.get(&icon.name)).and_then(Value::as_str) else { continue };
            // Two drawings in Base64, and what is around them.
            size += svg.len() * 8 / 3 + 500;
            if size > BUDGET {
                break;
            }
            shown.push(json!({"group": icon.group, "category": icon.category, "name": icon.name, "svg": svg}));
        }
        screen["more"] = json!(found.len() > wanted.len() && size <= BUDGET);
        screen["full"] = json!(size > BUDGET);
        screen["pages"] = json!(pages);
        screen["shown"] = Value::Array(shown);
        Ok(())
    }

    async fn resume(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        screen["recent"] = store["recent"].clone();
        screen["category"] = store["category"].clone();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let pair = |name: &str| (name.to_owned(), name.to_owned());
        let mut general = vec![pair("All")];
        if !recent(screen).is_empty() {
            general.push(pair("Recent"));
        }
        let categories = kit::array(&screen["groups"]).iter().filter_map(Value::as_str).map(pair).collect();
        Some(kit::menu(view, "Select category", selected(screen), "category", &[("General", general), ("Categories", categories)]))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        // These are the same for every icon, except that a copy makes the icon a recent one.
        for (index, icon) in kit::array(&screen["shown"]).iter().enumerate() {
            let (group, name, svg) = (text(icon, "group"), text(icon, "name"), text(icon, "svg"));
            let mut ids = vec![view.action("Copy SVG", "take", json!(["svg", index])), view.action("Copy React Component", "take", json!(["react", index])), view.action("Copy Data URI", "take", json!(["uri", index]))];
            kit::shortcut(view, &["cmd"], "u");
            for (title, what, key) in [("Copy HTML Tag", "html", "h"), ("Copy CDN Link", "cdn", "c"), ("Copy NPM Install Command", "npm", "n"), ("Copy Import Statement", "import", "i")] {
                ids.push(kit::grouped_action(view, "Webfont", title, "take", json!([what, index])));
                kit::shortcut(view, &["cmd"], key);
            }
            ids.push(kit::grouped_action(view, "Links", "Open Icon on Remix Icon Website", "open", format!("https://remixicon.com/icon/{name}")));
            ids.push(kit::grouped_action(view, "Links", "Remix Icon GitHub Page", "open", "https://github.com/Remix-Design/RemixIcon"));
            let [light, dark] = INK.map(|ink| svg.replace("currentColor", ink));
            let tile = kit::tile(&format!("{group}-{name}"), name, "", kit::themed(&light, &dark, name), ids);
            match sections.last_mut().filter(|(title, _)| *title == group) {
                Some((_, tiles)) => tiles.push(tile),
                None => sections.push((group, vec![tile])),
            }
        }
        let mut children: Vec<Value> = sections.into_iter().map(|(title, tiles)| kit::section(title, "", tiles)).collect();
        if children.is_empty() {
            children.push(kit::nothing(screen, "No Icons Found", "Try another name, or another category in the menu.", &[]));
        }
        let title = if screen["full"] == true { "Search Remix Icon Library – type a name to see more" } else { "Search Remix Icon Library" };
        let props = kit::also(kit::also(kit::props(screen, "Search icons...", screen["more"] == true), "columns", 8), "inset", "large");
        (title.into(), kit::collection(screen, children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "category" {
            let chosen = json!(kit::chosen(payload));
            keep(ctx, "category", move |_| chosen).await?;
            return Ok(After::Reload);
        }
        let icon = kit::array(&screen["shown"]).get(kit::count(&data[1])).ok_or("This icon is not in the list any more")?;
        let (name, svg) = (text(icon, "name"), text(icon, "svg"));
        let copied = match data[0].as_str().unwrap_or_default() {
            "react" => format!(r#"<{} size={{24}} color="currentColor" />"#, component(name)),
            "uri" => kit::svg_uri(svg),
            "html" => format!(r#"<i class="ri-{name}"></i>"#),
            "cdn" => CDN.into(),
            "npm" => "npm install remixicon --save".into(),
            "import" => "import 'remixicon/fonts/remixicon.css';".into(),
            _ => svg.to_owned(),
        };
        kit::copy_text(ctx, &copied).await?;
        let used = json!({"category": icon["category"], "name": icon["name"]});
        let mut first = icon.clone();
        first["group"] = json!("Recent");
        let update = move |store: &Value| {
            let others = kit::array(&store["recent"]).iter().filter(|known| known["name"] != used["name"]).cloned();
            std::iter::once(used.clone()).chain(others).take(RECENT).collect()
        };
        // The copy is made; a list of recent icons that cannot be saved must not look like a failure.
        match keep(ctx, "recent", update).await {
            Ok(()) => {
                self.resume(ctx, payload, screen).await?;
                if matches!(selected(screen), "All" | "Recent") {
                    let shown = kit::array(&screen["shown"]).iter();
                    let old = shown.clone().filter(|icon| icon["group"] == "Recent" && icon["name"] != first["name"]).take(RECENT - 1);
                    let rest = shown.clone().filter(|icon| icon["group"] != "Recent");
                    screen["shown"] = std::iter::once(&first).chain(old).chain(rest).cloned().collect();
                }
                Ok(After::Said("Copied to Clipboard".into()))
            }
            Err(_) => Ok(After::Said("Copied, but the recent icons could not be saved".into())),
        }
    }
}

fn selected(screen: &Value) -> &str {
    let chosen = text(screen, "category");
    let known = match chosen {
        "Recent" => !recent(screen).is_empty(),
        // Before the first answer the list of categories is empty.
        _ => kit::array(&screen["groups"]).is_empty() || kit::array(&screen["groups"]).iter().any(|group| group == chosen),
    };
    if known && category(chosen) { chosen } else { "All" }
}

async fn keep(ctx: &ExtensionContext, name: &'static str, value: impl FnOnce(&Value) -> Value + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let value = value(store);
        if !store.is_object() {
            *store = json!({});
        }
        store[name] = value;
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Remix, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_names_equal_the_original() {
        for (name, expected) in [("arrow-down-box-fill", "RiArrowDownBoxFill"), ("24-hours-line", "Ri24HoursLine"), ("4k-fill", "Ri4kFill"), ("a_b", "RiAB")] {
            assert_eq!(component(name), expected);
        }
    }

    #[test]
    fn names_cannot_leave_their_folder() {
        for bad in ["../x", "a/b", "a.b", "", "a\\b", "a%2f"] {
            assert!(!plain(bad) && !category(bad), "{bad}");
        }
        assert!(category("Health & Medical") && plain("24-hours-line"));
    }

    #[test]
    fn menu_and_search_choose_icons() {
        let groups = catalogue(r#"{"categories":[{"name":"Arrows","icons":["arrow-up","../x"]},{"name":"User & Faces","icons":["user-up","bear"]},{"name":"a/b","icons":["c"]}]}"#);
        assert_eq!(groups.len(), 2);
        let old = recent(&json!({"recent": [{"category": "Arrows", "name": "arrow-up"}, {"category": "..", "name": "x"}, 5]}));
        assert_eq!(old.len(), 1);
        let names = |chosen, query| select(&groups, &old, chosen, query).into_iter().map(|icon| format!("{}/{}", icon.group, icon.name)).collect::<Vec<_>>();
        assert_eq!(names("All", "UP"), ["Recent/arrow-up", "Arrows/arrow-up", "User & Faces/user-up"]);
        assert_eq!(names("Recent", ""), ["Recent/arrow-up"]);
        assert_eq!(names("User & Faces", ""), ["User & Faces/user-up", "User & Faces/bear"]);
        assert!(names("All", "ж👋").is_empty());
    }

    #[test]
    fn a_forgotten_category_leaves_a_way_out() {
        assert_eq!(selected(&json!({"category": "Gone", "groups": ["Arrows"]})), "All");
        assert_eq!(selected(&json!({"category": "Recent", "groups": ["Arrows"]})), "All");
        assert_eq!(selected(&json!({"category": "Arrows", "groups": ["Arrows"]})), "Arrows");
        assert_eq!(selected(&json!({})), "All");
    }
}
