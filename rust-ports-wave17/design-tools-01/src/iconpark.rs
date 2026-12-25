//! IconPark: search the icons of the published package, style them, copy or save them as SVG.
use crate::{
    files::{self, Public},
    joined,
    kit::{self, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NAMES: Public = Public {
    name: "iconpark-names.json",
    url: "https://cdn.jsdelivr.net/npm/@icon-park/svg@1.4.2/icons.json",
    limit: 8 * 1024 * 1024,
    days: 90,
    good: |text| !read_names(text).is_empty(),
};
const DRAWINGS: Public = Public {
    name: "iconpark-drawings.js",
    url: "https://cdn.jsdelivr.net/npm/@icon-park/svg@1.4.2/+esm",
    limit: 24 * 1024 * 1024,
    days: 90,
    good: |text| text.contains("function(") && text.contains("<svg "),
};
const WEBSITE: &str = "https://iconpark.oceanengine.com/official";
const STORE: &str = "style";
const ALL: &str = "All";
const COLUMNS: usize = 8;
const PAGE: usize = COLUMNS * 12;
/// The app refuses views above 2 MB; drawings are most of it.
const BUDGET: usize = 1_300_000;
/// Size of a drawing on the screen, in pixels.
const SHOWN: &str = "144";
/// The colour that stands for "no colour chosen" and follows the theme of the app.
const NEUTRAL: &str = "#333";

const THEMES: [(&str, &str); 4] = [("outline", "Outline"), ("filled", "Filled"), ("two-tone", "Two Tone"), ("multi-color", "Multi Color")];
/// Field, title, first value, and the themes that use the colour.
const PAINTS: [(&str, &str, &str, &str); 8] = [
    ("outlineFill", "Stroke Color", NEUTRAL, "outline"),
    ("filledFill", "Fill Color", "#85B5FF", "filled"),
    ("twoToneFill", "Stroke Color", "#086CFF", "two-tone"),
    ("twoToneSecond", "Fill Color", "#85B5FF", "two-tone"),
    ("outStroke", "Outer Stroke Color", "#4230DA", "multi-color"),
    ("outFill", "Outer Fill Color", "#FFFFFF", "multi-color"),
    ("innerStroke", "Inner Stroke Color", "#FF5675", "multi-color"),
    ("innerFill", "Inner Fill Color", "#FF5675", "multi-color"),
];

struct IconPark;

/// Search text, name and category of every icon.
type Names = Vec<(String, String, String)>;

fn read_names(raw: &str) -> Names {
    let list: Value = serde_json::from_str(raw).unwrap_or_default();
    let entry = |icon: &Value| {
        let (name, group) = (text(icon, "name"), text(icon, "category"));
        let plain = !name.is_empty() && name.len() < 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let words = [name.replace('-', " "), name.to_owned(), text(icon, "title").into(), group.into(), kit::strings(&icon["tag"]).join(" ")];
        plain.then(|| (words.join("\n").to_lowercase(), name.to_owned(), ui::clean_line(group, 60)))
    };
    kit::array(&list).iter().filter_map(entry).collect()
}

struct Package {
    names: Names,
    drawings: String,
}

/// Both files of the package, kept in memory while the extension runs.
async fn package(ctx: &ExtensionContext, again: bool) -> Result<Arc<Package>, Fault> {
    static KNOWN: Mutex<Option<Arc<Package>>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(package) = known().clone().filter(|_| !again) {
        return Ok(package);
    }
    let (names, drawings) = tokio::try_join!(files::public(ctx, &NAMES, again), files::public(ctx, &DRAWINGS, again))?;
    let package = Arc::new(Package { names: read_names(&names), drawings });
    *known() = Some(package.clone());
    Ok(package)
}

/// The place in the package where the drawing of every wanted icon starts.
fn find<'a>(package: &'a str, wanted: &[String]) -> HashMap<&'a str, &'a str> {
    let mut found = HashMap::new();
    for (at, _) in package.match_indices("\",function(") {
        if found.len() == wanted.len() {
            break;
        }
        let (before, after) = package.split_at(at);
        let Some((_, name)) = before.rsplit_once('"') else { continue };
        if wanted.iter().any(|w| w == name) {
            if let Some((_, drawing)) = after.split_once("return") {
                found.insert(name, drawing);
            }
        }
    }
    found
}

/// The value of a setting, or the first one if it was never chosen or makes no sense.
fn setting<'a>(style: &'a Value, name: &str, first: &'a str, good: impl Fn(&str) -> bool) -> &'a str {
    Some(text(style, name)).filter(|value| good(value)).unwrap_or(first)
}

fn is_colour(raw: &str) -> bool {
    raw.strip_prefix('#').is_some_and(|hex| matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn paint<'a>(style: &'a Value, name: &str) -> &'a str {
    let first = PAINTS.iter().find(|(field, ..)| *field == name).map_or(NEUTRAL, |(_, _, first, _)| *first);
    setting(style, name, first, is_colour)
}

fn theme(style: &Value) -> &str {
    setting(style, "theme", "outline", |t| THEMES.iter().any(|(known, _)| *known == t))
}

fn size(style: &Value) -> &str {
    setting(style, "size", "12", |s| s.parse::<u32>().is_ok_and(|n| (12..=48).contains(&n)))
}

/// The four colours of a drawing: outer stroke, outer fill, inner stroke, inner fill.
fn colours(style: &Value) -> [&str; 4] {
    match theme(style) {
        "filled" => [paint(style, "filledFill"), paint(style, "filledFill"), "#FFF", "#FFF"],
        "two-tone" => [paint(style, "twoToneFill"), paint(style, "twoToneSecond"), paint(style, "twoToneFill"), paint(style, "twoToneSecond")],
        "multi-color" => ["outStroke", "outFill", "innerStroke", "innerFill"].map(|name| paint(style, name)),
        _ => [paint(style, "outlineFill"), "none", paint(style, "outlineFill"), "none"],
    }
}

/// Draws an icon. `neutral` replaces the colour that follows the theme of the app.
fn svg(drawing: &str, style: &Value, size: &str, neutral: &str) -> Option<String> {
    let colours = colours(style).map(|c| if c == NEUTRAL { neutral } else { c });
    let value = |name: &str| {
        let (_, name) = name.split_once('.')?;
        Some(match name {
            "size" => size.to_owned(),
            "strokeWidth" => setting(style, "strokeWidth", "3", |w| matches!(w, "1" | "2" | "3" | "4")).into(),
            "strokeLinecap" => setting(style, "cap", "round", |c| matches!(c, "butt" | "round" | "square")).into(),
            "strokeLinejoin" => setting(style, "join", "round", |j| matches!(j, "miter" | "round" | "bevel")).into(),
            // It only links a drawing to its own masks.
            "id" => "icon-tezbar".into(),
            _ => colours.get(name.strip_prefix("colors[")?.strip_suffix(']')?.parse::<usize>().ok()?)?.to_string(),
        })
    };
    joined::read(drawing, value).filter(|svg| svg.contains("<svg ") && svg.ends_with("</svg>"))
}

fn title(name: &str) -> String {
    let words = name.split('-').map(|word| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_ascii_uppercase().to_string() + letters.as_str()).unwrap_or_default()
    });
    words.collect::<Vec<_>>().join(" ")
}

/// One icon in the chosen style and size, for a file or the clipboard.
async fn finished(ctx: &ExtensionContext, name: &str, style: Value) -> Result<String, Fault> {
    let (package, name) = (package(ctx, false).await?, name.to_owned());
    let drawn = files::blocking(move || {
        let found = find(&package.drawings, std::slice::from_ref(&name));
        Ok(found.get(name.as_str()).and_then(|drawing| svg(drawing, &style, &format!("{}em", size(&style)), NEUTRAL)))
    });
    drawn.await?.ok_or_else(|| Fault::titled("No Drawing", "This icon has no drawing that can be read."))
}

impl IconPark {
    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let chosen = text(&screen["values"], "theme");
        let chosen = if chosen.is_empty() { "outline" } else { chosen };
        let sizes: Vec<Value> = (12..=48).step_by(4).map(|n| json!([n.to_string(), format!("{n} em")])).collect();
        let widths: Vec<Value> = (1..=4).map(|n| json!([n.to_string(), n.to_string()])).collect();
        let redraw = view.callback("theme", Value::Null);
        let mut fields = vec![
            kit::field("Dropdown", "size", "Size", screen, "12", json!({"options": sizes})),
            kit::field("Dropdown", "strokeWidth", "Stroke Width", screen, "3", json!({"options": widths})),
            kit::field("Dropdown", "theme", "Theme", screen, "outline", json!({"options": THEMES, "actionId": redraw})),
        ];
        let paints = PAINTS.iter().filter(|(.., used)| *used == chosen);
        fields.extend(paints.map(|(name, title, first, _)| kit::field("TextField", name, title, screen, *first, json!({"placeholder": first}))));
        let named = |values: [&str; 3]| values.map(|v| json!([v, title(v)]));
        fields.push(kit::field("Dropdown", "cap", "Stroke Line Cap", screen, "round", json!({"options": named(["butt", "round", "square"])})));
        fields.push(kit::field("Dropdown", "join", "Stroke Line Join", screen, "round", json!({"options": named(["miter", "round", "bevel"])})));
        let ids = [view.submit("Save Style", "style", Value::Null), view.action("Reset Style", "reset", Value::Null)];
        ("Icon Style".into(), ui::node("Form", json!({"actionIds": ids}), fields))
    }

    fn general(&self, screen: &Value, view: &mut View) -> Vec<String> {
        let mut ids = vec![view.action("Configure Icon Style", "push", json!({"kind": "style"}))];
        kit::key(view, &["cmd"], ",");
        let (page, total) = (screen["page"].as_u64().unwrap_or(0), screen["total"].as_u64().unwrap_or(0));
        if (page + 1) * (PAGE as u64) < total {
            ids.push(view.action("Next Page", "page", json!(page + 1)));
            kit::key(view, &["cmd"], "arrowRight");
        }
        if page > 0 {
            ids.push(view.action("Previous Page", "page", json!(page - 1)));
            kit::key(view, &["cmd"], "arrowLeft");
        }
        ids.push(view.action("Open IconPark", "open", WEBSITE));
        ids.push(view.action("Refresh Icons", "again", Value::Null));
        ids
    }
}

impl App for IconPark {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "icons", "server": true, "grid": true, "query": "", "group": ALL, "page": 0})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let style = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if screen["kind"] == "style" {
            if screen["values"].is_null() {
                screen["values"] = style;
            }
            return Ok(());
        }
        let package = package(ctx, screen["again"].take() == true).await?;
        // Another search starts at its first page.
        let asked = json!([screen["query"], screen["group"]]);
        if screen["asked"] != asked {
            (screen["page"], screen["asked"]) = (json!(0), asked);
        }
        let (query, group) = (text(screen, "query").to_lowercase(), text(screen, "group").to_owned());
        let page = usize::try_from(screen["page"].as_u64().unwrap_or(0)).unwrap_or(0);
        let done = files::blocking(move || {
            let mut groups: Vec<&str> = package.names.iter().map(|(.., g)| g.as_str()).filter(|g| !g.is_empty()).collect();
            groups.sort_unstable();
            groups.dedup();
            let words: Vec<&str> = query.split_whitespace().collect();
            let hits = package.names.iter().filter(|(hay, _, g)| (group == ALL || *g == group) && words.iter().all(|w| hay.contains(w)));
            let hits: Vec<&String> = hits.map(|(_, name, _)| name).collect();
            let page = page.min(hits.len().saturating_sub(1) / PAGE);
            let names: Vec<String> = hits.iter().skip(page * PAGE).take(PAGE).map(|name| (*name).clone()).collect();
            let found = find(&package.drawings, &names);
            let mut left = BUDGET;
            let icons = names.iter().map(|name| {
                let draw = |neutral| svg(found.get(name.as_str())?, &style, SHOWN, neutral).map(|svg| kit::svg_uri(&svg));
                let pair = draw("#1f2328").zip(draw("#f0f3f6")).filter(|(light, dark)| light.len() + dark.len() <= left);
                left -= pair.as_ref().map_or(0, |(light, dark)| light.len() + dark.len());
                json!({"name": name, "drawn": pair.map(|(light, dark)| json!({"light": light, "dark": dark}))})
            });
            Ok(json!({"icons": icons.collect::<Vec<_>>(), "total": hits.len(), "page": page, "groups": groups}))
        });
        for (name, value) in done.await?.as_object().into_iter().flatten() {
            screen[name] = value.clone();
        }
        Ok(())
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        let mut props = kit::searched(screen, "Search icons in English or Chinese");
        props["columns"] = json!(COLUMNS);
        let groups = kit::array(&screen["groups"]).iter().filter_map(Value::as_str);
        let options = [ALL].into_iter().chain(groups).map(|g| (g, g));
        props["searchBarAccessory"] = view.dropdown("Category", text(screen, "group"), "group", options);
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "style" {
            return self.form(screen, view);
        }
        let general = self.general(screen, view);
        let icons = kit::array(&screen["icons"]);
        let items: Vec<Value> = icons
            .iter()
            .map(|icon| {
                let name = text(icon, "name");
                let mut ids = vec![view.action("Download SVG Icon", "download", name), view.action("Copy SVG Code", "copy-svg", name)];
                ids.extend(general.iter().cloned());
                let picture = if icon["drawn"].is_object() { icon["drawn"].clone() } else { json!("◇") };
                let content = json!({"value": {"source": picture}, "tooltip": name});
                ui::node("Grid.Item", json!({"id": name, "title": title(name), "content": content, "actionIds": ids}), vec![])
            })
            .collect();
        let children = if items.is_empty() {
            vec![ui::empty("Grid.EmptyView", "No Icons Found", "Try another word or another category.", &general)]
        } else {
            let first = screen["page"].as_u64().unwrap_or(0) * PAGE as u64 + 1;
            let note = format!("{first} to {} of {}", first + icons.len() as u64 - 1, screen["total"]);
            vec![ui::node("Grid.Section", json!({"title": "Icons", "subtitle": note}), items)]
        };
        ("IconPark".into(), ui::node("Grid", self.frame(screen, view), children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = data.as_str().unwrap_or_default();
        match verb {
            "group" => {
                screen["group"] = json!(text(&payload["formValues"], "value"));
                Ok(After::Reload)
            }
            "page" => {
                screen["page"] = data;
                Ok(After::Reload)
            }
            "again" => {
                screen["again"] = json!(true);
                Ok(After::Reload)
            }
            "copy-svg" => {
                let style = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                let svg = finished(ctx, name, style).await?;
                ui::checked(sdk::copy(ctx, &svg).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("SVG Copied".into(), title(name)))
            }
            "download" => {
                let style = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                let svg = finished(ctx, name, style).await?;
                let path = files::save(files::downloads()?, files::safe_stem(name), "svg", svg.into_bytes()).await?;
                Ok(After::Said("SVG Saved".into(), path.to_string_lossy().into_owned()))
            }
            "theme" => {
                // Another theme has other colours, so the form is drawn again with them.
                let mut values = screen["values"].as_object().cloned().unwrap_or_default();
                if let Some(typed) = kit::typed(payload, screen).as_object() {
                    values.extend(typed.clone());
                }
                if let Some(chosen) = values.remove("value") {
                    values.insert("theme".into(), chosen);
                }
                screen["values"] = Value::Object(values);
                Ok(After::Redraw)
            }
            "style" => {
                let mut kept = screen["values"].as_object().cloned().unwrap_or_default();
                let typed = kit::typed(payload, screen);
                let used = text(&typed, "theme").to_owned();
                let paints = PAINTS.iter().filter(|(.., theme)| *theme == used);
                let bad = paints.filter(|(name, ..)| !is_colour(text(&typed, name).trim()));
                kit::wrong(screen, bad.map(|(name, ..)| (*name, "Use a HEX color such as #086CFF".to_owned())).collect())?;
                for (name, value) in typed.as_object().into_iter().flatten() {
                    kept.insert(name.clone(), json!(value.as_str().unwrap_or_default().trim()));
                }
                sdk::update_store(ctx, STORE, move |store| {
                    *store = Value::Object(kept);
                    Ok(())
                })
                .await?;
                Ok(After::Return("Style Saved".into(), String::new()))
            }
            "reset" => {
                sdk::update_store(ctx, STORE, |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
                Ok(After::Return("Style Reset".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&IconPark, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODULE: &str = r#"function t(e,k){return 1}var w=t("a-cane",function(e){return'<?xml version="1.0"?><svg width="'+e.size+'"><path fill="'+e.colors[1]+'" stroke="'+e.colors[0]+'" stroke-width="'+e.strokeWidth+'"/></svg>'}),L=t("bad",function(e){return alert(1)}),M=t("last-one",function(e){return'<svg id="'+e.id+'"></svg>'});"#;

    #[test]
    fn drawings_are_found_and_styled() {
        let wanted = ["last-one".to_owned(), "a-cane".into(), "bad".into(), "none".into()];
        let found = find(MODULE, &wanted);
        assert_eq!(found.len(), 3);
        let cane = svg(found["a-cane"], &json!({}), "12em", NEUTRAL).unwrap();
        assert!(cane.contains("width=\"12em\"") && cane.contains("fill=\"none\" stroke=\"#333\" stroke-width=\"3\""), "{cane}");
        let style = json!({"theme": "two-tone", "twoToneSecond": "#abc", "twoToneFill": "\"><script>", "strokeWidth": "9"});
        let cane = svg(found["a-cane"], &style, "1", "#fff").unwrap();
        assert!(cane.contains("fill=\"#abc\" stroke=\"#086CFF\" stroke-width=\"3\"") && !cane.contains("script"), "{cane}");
        assert!(svg(found["bad"], &json!({}), "1", "x").is_none());
        for broken in ["", "\",function(", "привет\",function(e){return", "\"a\",function(e){"] {
            assert!(find(broken, &wanted).is_empty(), "{broken}");
        }
    }

    #[test]
    fn styles_fall_back_to_the_first_values() {
        assert_eq!(colours(&json!({"theme": "нет"})), [NEUTRAL, "none", NEUTRAL, "none"]);
        assert_eq!(colours(&json!({"theme": "multi-color", "outFill": "#123"})), ["#4230DA", "#123", "#FF5675", "#FF5675"]);
        assert_eq!(colours(&json!({"theme": "filled"}))[3], "#FFF");
        assert_eq!((size(&json!({"size": "500"})), size(&json!({"size": "24"}))), ("12", "24"));
        assert_eq!(title("a-cane"), "A Cane");
    }

    #[test]
    fn names_are_read_defensively() {
        let raw = json!([{"name": "a-cane", "title": "拐杖", "category": "Clothes", "tag": ["木棍", 1]}, {"name": "../x"}, {"name": ""}, null]).to_string();
        let names = read_names(&raw);
        assert_eq!(names.len(), 1);
        assert!(["拐杖", "a cane", "a-cane", "clothes", "木棍"].iter().all(|w| names[0].0.contains(w)));
        for bad in ["", "{}", "[1]", "nope"] {
            assert!(read_names(bad).is_empty(), "{bad}");
        }
    }
}
