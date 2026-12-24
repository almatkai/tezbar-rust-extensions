//! Sanity Icons: search Sanity's icon set, copy names, imports and SVG files.
//! The list with its search words is Sanity's public icon dataset; the files are on GitHub.
use crate::shared::{self, Budget, Catalog, Draw, Step, Want, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Sanity Icons";
const DATASET: &str = "https://ppsg7ml5.apicdn.sanity.io/v2024-01-01/data/query/icons";
const QUERY: &str = "*[_type==\"icon\"]|order(filename asc){filename,namedExport,tags}";
const FILES: &str = "https://cdn.jsdelivr.net/gh/sanity-io/icons@main/packages/icons/export";
const STYLES: [(&str, &str); 3] = [("all", "All Styles"), ("outline", "Outline"), ("filled", "Filled")];

static ICONS: Catalog = Catalog::new("icons");

fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 80 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Keeps `[name, component, search words]` of every usable entry.
fn parse(reply: &Value) -> Vec<Value> {
    let icon = |entry: &Value| {
        let name = ui::text(entry, "filename").trim_end_matches(".svg");
        let component = ui::text(entry, "namedExport");
        let mut tags: Vec<String> = shared::strings(&entry["tags"]).iter().map(|tag| tag.to_lowercase()).collect();
        tags.sort();
        tags.dedup();
        (plain(name) && plain(component)).then(|| json!([name, component, ui::bounded(&tags.join(", "), 6000)]))
    };
    shared::list(&reply["result"]).iter().filter_map(icon).collect()
}

async fn fetch() -> Result<Value, String> {
    let url = format!("{DATASET}?query={}", sdk::encode_component(QUERY));
    let icons = parse(&web::Request::get(url).json().await?);
    if icons.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(Value::Array(icons))
}

fn part(icon: &Value, at: usize) -> &str {
    icon[at].as_str().unwrap_or_default()
}

/// An outlined icon and its filled twin share one tile.
struct Pair<'a> {
    name: &'a str,
    outline: Option<&'a Value>,
    filled: Option<&'a Value>,
}

fn pairs(icons: &[Value]) -> Vec<Pair<'_>> {
    let mut found: Vec<Pair> = Vec::new();
    for icon in icons {
        let full = part(icon, 0);
        let filled = full.strip_suffix("-filled");
        let name = filled.or(full.strip_suffix("-outline")).unwrap_or(full);
        let at = found.iter().position(|pair| pair.name == name).unwrap_or_else(|| {
            found.push(Pair { name, outline: None, filled: None });
            found.len() - 1
        });
        *(if filled.is_some() { &mut found[at].filled } else { &mut found[at].outline }) = Some(icon);
    }
    found
}

/// 0 to 2 for a match in the name, 3 for a match in the search words only.
fn rank(pair: &Pair, query: &str) -> Option<u8> {
    let name = pair.name.replace('-', " ");
    if shared::has_words(&name, query) {
        return Some(shared::closeness(&name, query));
    }
    let known = [pair.outline, pair.filled].into_iter().flatten();
    known.into_iter().any(|icon| shared::has_words(&format!("{name} {}", part(icon, 2)), query)).then_some(3)
}

fn import(component: &str) -> String {
    let module = component.strip_suffix("Icon").filter(|m| !m.is_empty()).unwrap_or(component);
    format!("import {{{component}}} from '@sanity/icons/{module}'")
}

fn url(name: &str) -> String {
    format!("{FILES}/{name}.svg")
}

fn key(name: &str) -> String {
    format!("sanity-{name}")
}

/// The files use one fixed dark colour instead of the text colour.
fn follow_theme(svg: &str) -> String {
    svg.replace("#0D0E12", "currentColor").replace("#0d0e12", "currentColor")
}

fn actions(view: &mut ui::View, icon: &Value, prefix: &str) -> Vec<String> {
    let (name, component) = (part(icon, 0), part(icon, 1));
    vec![
        view.action(&format!("Copy {prefix}Name"), "copy", name),
        view.action(&format!("Copy {prefix}SVG"), "copy-svg", shared::art(&key(name), &url(name))),
        view.action(&format!("Copy {prefix}React Import"), "copy", import(component)),
        view.action(&format!("Copy {prefix}React Component Name"), "copy", component),
        view.action(&format!("Download {prefix}SVG"), "save", shared::download(&url(name), &format!("{name}.svg"))),
    ]
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let loaded = match ICONS.load(ctx, 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let query = ui::text(shared::top(state), "q").replace(['-', '_'], " ");
    let style = STYLES.map(|s| s.0).into_iter().find(|id| *id == shared::top(state)["style"]).unwrap_or("all");
    let mut found: Vec<(u8, Pair)> = Vec::new();
    for mut pair in pairs(shared::list(&loaded.data)) {
        match style {
            "outline" => pair.filled = None,
            "filled" => pair.outline = None,
            _ => {}
        }
        if pair.outline.or(pair.filled).is_none() {
            continue;
        }
        if let Some(rank) = rank(&pair, &query) {
            found.push((if query.trim().is_empty() { 0 } else { rank }, pair));
        }
    }
    found.sort_by_key(|(rank, _)| *rank);
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let shown: Vec<&Value> = page.iter().filter_map(|(_, pair)| pair.outline.or(pair.filled)).collect();
    let wants: Vec<Want> = shown.iter().map(|icon| Want::new(&key(part(icon, 0)), url(part(icon, 0)))).collect();
    let drawings = shared::svgs(ctx, &wants).await;

    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for ((icon, (_, pair)), svg) in shown.iter().zip(page).zip(drawings) {
        let mut ids = actions(&mut view, icon, "");
        let twin = pair.outline.and(pair.filled);
        if let Some(filled) = twin {
            ids.extend(actions(&mut view, filled, "Filled "));
        }
        let picture = budget.take(svg.and_then(|svg| shared::picture(&follow_theme(&svg))));
        let note = if twin.is_some() { "Outline and filled" } else { "" };
        let picture = picture.unwrap_or_else(shared::placeholder);
        tiles.push(shared::tile(part(icon, 0), pair.name, note, picture, ids));
    }
    let mut props = shared::searchable(state, "Search by name or meaning");
    props["columns"] = json!(6);
    props["searchBarAccessory"] = view.dropdown("Style", style, "style", STYLES.into_iter());
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another word or style", &[])]
    } else {
        vec![shared::shelf(&window.title("icons"), tiles)]
    };
    draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, children)), loaded.stale.as_deref())
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let draw = match shared::step(ctx, op, payload, state, json!({"style": "all"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, _) if verb == "style" => {
            shared::set(state, "style", ui::text(&payload["formValues"], "value"));
            shared::set(state, "start", 0);
            Draw::default()
        }
        Step::Act(..) => Draw::default(),
        Step::Draw(draw) => draw,
    };
    Ok(show(ctx, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Value> {
        parse(&json!({"result": [
            {"filename": "bookmark-filled.svg", "namedExport": "BookmarkFilledIcon", "tags": ["Saved"]},
            {"filename": "bookmark.svg", "namedExport": "BookmarkIcon", "tags": ["save", "save"]},
            {"filename": "bulb-outline.svg", "namedExport": "BulbOutlineIcon", "tags": ["idea"]},
            {"filename": "star-filled.svg", "namedExport": "StarFilledIcon", "tags": null},
            {"filename": "../x.svg", "namedExport": "X"}, {"filename": null}, 5
        ]}))
    }

    #[test]
    fn filled_and_outlined_icons_are_paired() {
        let icons = sample();
        let seen: Vec<_> = pairs(&icons)
            .iter()
            .map(|pair| (pair.name.to_owned(), pair.outline.is_some(), pair.filled.is_some()))
            .collect();
        let expected = [("bookmark", true, true), ("bulb", true, false), ("star", false, true)];
        assert_eq!(seen, expected.map(|(name, outline, filled)| (name.to_owned(), outline, filled)));
        assert_eq!(part(&icons[1], 2), "save");
    }

    #[test]
    fn names_rank_above_search_words() {
        let icons = sample();
        let pairs = pairs(&icons);
        assert_eq!(rank(&pairs[0], "Bookmark"), Some(0));
        assert_eq!(rank(&pairs[0], "saved"), Some(3));
        assert_eq!(rank(&pairs[1], "bulb idea"), Some(3));
        assert_eq!(rank(&pairs[1], "звезда"), None);
    }

    #[test]
    fn imports_use_the_module_of_the_icon() {
        assert_eq!(import("AddIcon"), "import {AddIcon} from '@sanity/icons/Add'");
        assert_eq!(import("Icon"), "import {Icon} from '@sanity/icons/Icon'");
        assert!(follow_theme("<path stroke=\"#0D0E12\"/>").contains("currentColor"));
    }
}
