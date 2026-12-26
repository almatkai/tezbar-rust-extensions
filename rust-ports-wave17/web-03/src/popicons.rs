//! The icon set Popicons in three styles, to copy as SVG or JSX. The icons are read from the
//! project's own service when the command opens; the last good answer is kept for offline use.
use crate::kit::{self, text, After, App, Fault, View};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "Popicons";
const STYLES: [(&str, &str); 3] = [("line", "Line"), ("solid", "Solid"), ("duotone", "Duotone")];
const PAGE: usize = 90;
/// A view may have 2 MB; the pictures are most of it.
const VIEW_BYTES: usize = 1_500_000;
const SVG_BYTES: usize = 64 * 1024;
/// What a picture may consist of. Scripts, links and foreign content are left out.
const SHAPES: [&str; 14] =
    ["svg", "g", "path", "circle", "ellipse", "rect", "line", "polyline", "polygon", "defs", "clipPath", "mask", "linearGradient", "stop"];

struct Popicons;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Popicons, ctx, command, op, payload, state).await
}

/// The icons of an answer that have a name and a picture.
fn icons(answer: &Value) -> Option<Vec<Value>> {
    let good = |icon: &&Value| !text(icon, "icon").is_empty() && icon["svg"].as_str().is_some_and(|svg| svg.len() <= SVG_BYTES);
    let short = |icon: &Value| {
        let tags: Vec<String> = kit::array(&icon["tags"]).iter().take(100).map(kit::show).collect();
        json!({"icon": kit::show(&icon["icon"]), "category": kit::show(&icon["category"]), "tags": tags.join(" "), "svg": icon["svg"]})
    };
    Some(answer["data"].as_array()?.iter().filter(good).take(5000).map(short).collect())
}

/// The icons that were not there before. Without an earlier set nothing counts as new.
fn added(old: &[Value], now: &[Value]) -> Vec<Value> {
    if old.is_empty() || now.len() <= old.len() {
        return vec![];
    }
    let known: HashSet<&str> = old.iter().map(|icon| text(icon, "icon")).collect();
    now.iter().filter(|icon| !known.contains(text(icon, "icon"))).cloned().collect()
}

/// `fill-rule` is `fillRule` in JSX.
fn camel(name: &str) -> String {
    let mut parts = name.split('-');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut letters = part.chars();
        out.extend(letters.next().map(|c| c.to_ascii_uppercase()));
        out.push_str(letters.as_str());
    }
    if out == "class" { "className".into() } else { out }
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn write(node: Node, depth: usize, color: Option<&str>, jsx: bool, out: &mut String) {
    let name = node.tag_name().name();
    if !node.is_element() || depth > 12 || !SHAPES.contains(&name) {
        return;
    }
    let indent = "  ".repeat(depth);
    out.push_str(&format!("{indent}<{name}"));
    if depth == 0 {
        out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
    for attribute in node.attributes() {
        let (key, value) = (attribute.name(), attribute.value());
        // No event handlers, no addresses. A style text is not valid in JSX.
        if attribute.namespace().is_some() || key.starts_with("on") || key == "href" || (jsx && key == "style") {
            continue;
        }
        let value = color.filter(|_| matches!(key, "fill" | "stroke") && value != "none").unwrap_or(value);
        out.push_str(&format!(" {}=\"{}\"", if jsx { camel(key) } else { key.to_owned() }, escape(value)));
    }
    let start = out.len();
    out.push_str(">\n");
    let inner = out.len();
    for child in node.children() {
        write(child, depth + 1, color, jsx, out);
    }
    if out.len() == inner {
        out.truncate(start);
        out.push_str(" />\n");
    } else {
        out.push_str(&format!("{indent}</{name}>\n"));
    }
}

/// The picture on indented lines, with `color` in place of every fill and stroke but "none".
fn drawing(svg: &str, color: Option<&str>, jsx: bool) -> Option<String> {
    let options = ParsingOptions { allow_dtd: false, nodes_limit: 2000, ..ParsingOptions::default() };
    let document = Document::parse_with_options(svg.trim(), options).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }
    let mut out = String::new();
    write(root, 0, color, jsx, &mut out);
    Some(out.trim_end().to_owned())
}

fn preview(svg: &str) -> Option<Value> {
    let tinted = |color| Some(format!("data:image/svg+xml;base64,{}", STANDARD.encode(drawing(svg, Some(color), false)?)));
    Some(json!({"source": {"light": tinted("#1c1c1e")?, "dark": tinted("#f2f2f2")?}}))
}

/// "Files & documents" as "Files & Documents".
fn title_case(text: &str) -> String {
    let word = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|c| c.to_uppercase().collect::<String>() + &letters.as_str().to_lowercase()).unwrap_or_default()
    };
    text.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

async fn fetch(style: &str) -> Result<Vec<Value>, Fault> {
    let name = STYLES.iter().find(|(id, _)| *id == style).map_or("Line", |(_, name)| *name);
    let address = kit::address("https://popicons-universal.up.railway.app/v1/web/icons", &[("variant", &format!("Style={name}"))]);
    let reply = kit::read(|| web::Request::get(&address).limit(8 * 1024 * 1024)).await?;
    icons(&kit::judge(&reply, SERVICE)?).ok_or_else(|| kit::unreadable(SERVICE))
}

fn tile(icon: &Value, id: &str, view: &mut View) -> Option<Value> {
    let name = text(icon, "icon");
    let content = preview(text(icon, "svg"))?;
    let mut actions: Vec<String> =
        [("Copy SVG", "svg"), ("Copy JSX", "jsx")].into_iter().map(|(title, verb)| view.action(title, verb, name)).collect();
    actions.push(kit::copy(view, "Copy Name", name, "Copied the name"));
    Some(ui::node("Grid.Item", json!({"id": id, "title": name, "content": content, "actionIds": actions}), vec![]))
}

impl App for Popicons {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": true, "grid": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let chosen = sdk::read_store(ctx, "choice").await.unwrap_or_default();
        let style = STYLES.iter().map(|(id, _)| *id).find(|id| chosen["style"] == *id).unwrap_or("line");
        screen["style"] = json!(style);
        let store = format!("icons-{style}");
        let saved = sdk::read_store(ctx, &store).await.unwrap_or_default();
        let old = kit::array(&saved["icons"]);
        let now = match fetch(style).await {
            Ok(now) if !now.is_empty() => now,
            Ok(_) if old.is_empty() => vec![],
            Err(fault) if old.is_empty() => return Err(fault),
            _ => {
                screen["icons"] = json!(old);
                screen["new"] = chosen["new"].clone();
                screen["offline"] = json!(true);
                return Ok(());
            }
        };
        let new = added(old, &now);
        screen["new"] = if new.is_empty() { chosen["new"].clone() } else { json!(new) };
        screen["offline"] = json!(false);
        if !new.is_empty() {
            screen["said"] = json!(if new.len() == 1 { "1 new icon".into() } else { format!("{} new icons", new.len()) });
            sdk::update_store(ctx, "choice", move |store| {
                store["new"] = json!(new);
                Ok(())
            })
            .await?;
        }
        let kept = json!(now);
        screen["icons"] = kept.clone();
        sdk::update_store(ctx, &store, move |store| {
            store["icons"] = kept;
            Ok(())
        })
        .await?;
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let style = screen["style"].as_str().unwrap_or("line");
        Some(view.dropdown("Select Style", style, "style", STYLES.into_iter()))
    }

    fn draw(&self, screen: &Value, payload: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let fits = |icon: &&Value| query.is_empty() || kit::matches(query, &format!("{} {}", text(icon, "icon"), text(icon, "tags")));
        let all: Vec<&Value> = kit::array(&screen["icons"]).iter().filter(fits).collect();
        let new: Vec<&Value> = kit::array(&screen["new"]).iter().filter(fits).collect();
        let mut groups: Vec<(String, Vec<&Value>)> = vec![];
        for icon in &all {
            let category = title_case(text(icon, "category"));
            match groups.iter_mut().find(|(name, _)| *name == category) {
                Some((_, icons)) => icons.push(icon),
                None => groups.push((category, vec![icon])),
            }
        }
        if !new.is_empty() {
            groups.insert(0, ("New".into(), new));
        }

        let more_actions = vec![
            kit::refresh(view),
            view.action("Get Popicons", "open", "https://popicons.cc/"),
            view.action("Request Custom Icon Set", "open", "https://cal.com/uxthings/popicons"),
        ];
        let (limit, mut drawn, mut bytes, mut more) = (kit::shown(screen, PAGE), 0, 0, false);
        let mut sections = vec![];
        for (index, (name, icons)) in groups.iter().enumerate() {
            let mut tiles = vec![];
            for icon in icons {
                if drawn >= limit || bytes > VIEW_BYTES {
                    // With a full view only a search can show the rest.
                    more = bytes <= VIEW_BYTES;
                    break;
                }
                let id = format!("{}{}", if index == 0 && name == "New" { "new-" } else { "" }, text(icon, "icon"));
                if let Some(mut tile) = tile(icon, &id, view) {
                    if let Some(ids) = tile["props"]["actionIds"].as_array_mut() {
                        ids.extend(more_actions.iter().map(|id| json!(id)));
                    }
                    bytes += tile.to_string().len();
                    tiles.push(tile);
                    drawn += 1;
                }
            }
            if !tiles.is_empty() {
                sections.push(ui::node("Grid.Section", json!({"title": name, "subtitle": icons.len().to_string()}), tiles));
            }
        }
        if sections.is_empty() {
            sections.push(kit::nothing(screen, "No Icons Found", "No icon matches this search.", &more_actions));
        }
        let columns = match text(&payload["preferences"], "iconPreviewSize") {
            "small" => 8,
            "large" => 6,
            _ => 7,
        };
        let placeholder = if screen["offline"] == true { "Search the saved icons (Popicons does not answer)" } else { "Search icons" };
        ("Popicons".into(), kit::collection(screen, sections, kit::also(kit::props(screen, placeholder, more), "columns", columns)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "style" {
            let chosen = text(&payload["formValues"], "value").to_owned();
            if !STYLES.iter().any(|(id, _)| *id == chosen) {
                return Ok(After::Redraw);
            }
            sdk::update_store(ctx, "choice", move |store| {
                store["style"] = json!(chosen);
                Ok(())
            })
            .await?;
            screen["pages"] = json!(1);
            return Ok(After::Reload);
        }
        let icon = kit::array(&screen["icons"]).iter().chain(kit::array(&screen["new"])).find(|icon| icon["icon"] == data).ok_or("This icon is gone")?;
        let color = kit::setting(payload, "color").map(|color| kit::cut(color, 100));
        let picture = drawing(text(icon, "svg"), color.as_deref(), verb == "jsx").ok_or("This icon could not be read")?;
        kit::copy_text(ctx, &picture).await?;
        Ok(After::Said("Copied the icon".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: &str = "<svg width=\"20\" fill=\"none\" xmlns=\"http://www.w3.org/2000/svg\">\n<path d=\"M3 1\" fill-rule=\"evenodd\" fill=\"#201F29\" stroke=\"none\"/>\n</svg>\n";

    #[test]
    fn copies_as_svg_and_jsx() {
        assert_eq!(
            drawing(ICON, Some("currentColor"), false).unwrap(),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" fill=\"none\">\n  <path d=\"M3 1\" fill-rule=\"evenodd\" fill=\"currentColor\" stroke=\"none\" />\n</svg>"
        );
        assert_eq!(
            drawing(ICON, None, true).unwrap(),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" fill=\"none\">\n  <path d=\"M3 1\" fillRule=\"evenodd\" fill=\"#201F29\" stroke=\"none\" />\n</svg>"
        );
        assert!(drawing(ICON, Some("\"><script>"), false).unwrap().contains("fill=\"&quot;&gt;&lt;script&gt;\""));
    }

    #[test]
    fn a_picture_brings_nothing_else() {
        let nasty = "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:x=\"http://www.w3.org/1999/xlink\" onload=\"a()\"><script>b()</script><path x:href=\"https://c.example\" d=\"M0 0\"/><image href=\"https://d.example\"/></svg>";
        let clean = drawing(nasty, None, false).unwrap();
        assert!(!["onload", "script", "example", "image"].iter().any(|bad| clean.contains(bad)), "{clean}");
        assert!(drawing("<html/>", None, false).is_none() && drawing("", None, false).is_none());
        let deep = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{}{}</svg>", "<g>".repeat(900), "</g>".repeat(900));
        assert!(drawing(&deep, None, false).is_none_or(|text| text.len() < 2000));
    }

    #[test]
    fn new_icons_are_those_not_seen_before() {
        let set = |names: &[&str]| names.iter().map(|name| json!({"icon": name})).collect::<Vec<_>>();
        assert_eq!(added(&set(&["a", "b"]), &set(&["a", "b", "c"])), set(&["c"]));
        assert!(added(&[], &set(&["a"])).is_empty() && added(&set(&["a"]), &set(&["a"])).is_empty());
        assert_eq!(icons(&json!({"data": [{"icon": "a", "svg": 1}, {"svg": "x"}, 5, {"icon": "b", "svg": "x", "tags": ["c", "d"]}]})).unwrap().len(), 1);
        assert_eq!((title_case("Files & documents"), title_case("AI")), ("Files & Documents".into(), "Ai".into()));
    }
}
