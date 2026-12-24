//! CSS.GG: search the icon set, and thousands of characters that work as symbols.
//! Both lists come from the `css.gg` npm package at run time.
use crate::shared::{self, Budget, Catalog, Draw, Step, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const ICONS_URL: &str = "https://cdn.jsdelivr.net/npm/css.gg@2/icons/icons.json";
const GLYPHS_URL: &str = "https://cdn.jsdelivr.net/npm/css.gg@2/glyphs/glyphs.json";
const AUTHOR: &str = "https://github.com/astrit";
const FEATURED: &str = "featured";

static ICONS: Catalog = Catalog::new("icons");
static GLYPHS: Catalog = Catalog::new("glyphs");

fn part(entry: &Value, at: usize) -> &str {
    entry[at].as_str().unwrap_or_default()
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// `[tag, name, svg]`, sorted by tag and name. An icon is there once for each of its tags.
fn parse_icons(source: &Value) -> Vec<Value> {
    let mut icons = Vec::new();
    // The package groups some icons in lists.
    let groups = source.as_object().into_iter().flatten().map(|(_, group)| group);
    for icon in groups.flat_map(|group| group.as_array().map_or(std::slice::from_ref(group), Vec::as_slice)) {
        let (name, svg) = (ui::text(icon, "name"), ui::text(icon, "svg"));
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || !shared::is_svg(svg.as_bytes()) {
            continue;
        }
        icons.extend(ui::text(icon, "tags").split_whitespace().map(|tag| json!([tag.to_lowercase(), name, svg])));
    }
    icons.sort_by(|a, b| (part(a, 0), part(a, 1)).cmp(&(part(b, 0), part(b, 1))));
    icons
}

/// `{slug, title, symbols: [[name, symbol]]}` for each category, Featured first.
fn parse_glyphs(source: &Value) -> Vec<Value> {
    let category = |category: &Value| {
        let symbol = |entry: &Value| {
            let (name, symbol) = (ui::clean_line(ui::text(entry, "name"), 200), ui::text(entry, "symbol"));
            (!name.is_empty() && !symbol.is_empty() && symbol.chars().count() <= 8).then(|| json!([name, symbol]))
        };
        let symbols: Vec<_> = shared::list(&category["symbols"]).iter().filter_map(symbol).collect();
        let (slug, title) = (ui::text(category, "slug"), ui::text(category, "title"));
        (!slug.is_empty() && !symbols.is_empty()).then(|| json!({"slug": slug, "title": title, "symbols": symbols}))
    };
    let mut found: Vec<_> = shared::list(&source["categories"]["category"]).iter().filter_map(category).collect();
    found.sort_by_key(|entry| (entry["slug"] != FEATURED, ui::text(entry, "title").to_owned()));
    found
}

async fn fetch(url: &str, parse: fn(&Value) -> Vec<Value>) -> Result<Value, String> {
    let entries = parse(&web::Request::get(url).timeout(16).json().await?);
    if entries.is_empty() {
        return Err("The list has changed and could not be read".into());
    }
    Ok(Value::Array(entries))
}

/// The part of a result that is on screen, divided by heading.
fn shelves(rows: Vec<(String, Value)>) -> Vec<Value> {
    let mut shelves: Vec<(String, Vec<Value>)> = Vec::new();
    for (heading, tile) in rows {
        match shelves.last_mut().filter(|(last, _)| *last == heading) {
            Some((_, tiles)) => tiles.push(tile),
            None => shelves.push((heading, vec![tile])),
        }
    }
    shelves.into_iter().map(|(heading, tiles)| shared::shelf(&heading, tiles)).collect()
}

struct Page<'a> {
    title: &'a str,
    placeholder: &'a str,
    chosen: &'a str,
    options: Vec<(String, String)>,
    window: Window,
    rows: Vec<(String, Value)>,
}

fn draw(mut view: ui::View, state: &mut Value, page: Page) -> Value {
    let mut props = shared::searchable(state, page.placeholder);
    props["columns"] = json!(8);
    let options = page.options.iter().map(|(value, title)| (value.as_str(), title.as_str()));
    props["searchBarAccessory"] = view.dropdown("Category", page.chosen, "category", options);
    page.window.apply(&mut view, &mut props);
    let children = if page.rows.is_empty() {
        vec![ui::empty("Grid.EmptyView", "Nothing found", "Try another word or category", &[])]
    } else {
        shelves(page.rows)
    };
    shared::finish_loaded(view, state, page.title, ui::node("Grid", props, children))
}

async fn icons(ctx: &ExtensionContext, state: &mut Value, how: Draw) -> Value {
    let title = "CSS.GG Icons";
    let loaded = match ICONS.load(ctx, 7 * 24, how.force, fetch(ICONS_URL, parse_icons)).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, title, &reason),
    };
    let all = shared::list(&loaded.data);
    let top = shared::top(state);
    let query = ui::text(top, "q").replace(['-', '_'], " ");
    let chosen = Some(ui::text(top, "category")).filter(|tag| !tag.is_empty()).unwrap_or("all").to_owned();
    let mut tags: Vec<&str> = all.iter().map(|icon| part(icon, 0)).collect();
    tags.dedup();
    let words = |icon: &Value| format!("{} {}", part(icon, 1).replace('-', " "), part(icon, 0));
    let found: Vec<_> =
        all.iter().filter(|icon| (chosen == "all" || part(icon, 0) == chosen) && shared::has_words(&words(icon), &query)).collect();
    let window = Window::of(state, found.len());
    let (mut view, mut budget, mut rows) = (ui::View::default(), Budget::new(), Vec::new());
    for icon in &found[window.start..window.end] {
        let (tag, name) = (part(icon, 0), part(icon, 1));
        let actions = vec![
            view.action("Paste SVG", "icon", json!({"name": name, "paste": true})),
            view.action("Copy SVG", "icon", json!({"name": name, "paste": false})),
            view.action("Open in Browser", "open", format!("https://css.gg/icon/{name}")),
            view.action("Open Author on GitHub", "open", AUTHOR),
        ];
        let picture = budget.take(shared::picture(part(icon, 2))).unwrap_or_else(shared::blank);
        rows.push((capital(tag), shared::tile(&format!("{tag}/{name}"), name, "", picture, actions)));
    }
    let options = std::iter::once(("all".to_owned(), "All".to_owned())).chain(tags.iter().map(|tag| ((*tag).to_owned(), capital(tag))));
    let page = Page { title, placeholder: "Search icons, such as chevron", chosen: &chosen, options: options.collect(), window, rows };
    how.reply(draw(view, state, page), loaded.stale.as_deref())
}

/// `U+2318`, or several codes for a symbol made of parts.
fn codes(symbol: &str) -> String {
    symbol.chars().map(|c| format!("U+{:04X}", u32::from(c))).collect::<Vec<_>>().join(" ")
}

/// The app shows up to four characters that are not only ASCII in place of a picture. A selector
/// that has no width lets it show ASCII characters too.
fn as_picture(symbol: &str) -> Value {
    let text = if symbol.is_ascii() { format!("{symbol}\u{fe0e}") } else { symbol.to_owned() };
    if text.chars().count() > 4 { shared::blank() } else { json!(text) }
}

fn glyph_matches(entry: &Value, query: &str) -> bool {
    let (name, symbol, query) = (part(entry, 0).to_lowercase(), part(entry, 1), query.trim());
    let code = query.strip_prefix("U+").or_else(|| query.strip_prefix("u+"));
    let same_code = || code.and_then(|code| u32::from_str_radix(code, 16).ok()) == symbol.chars().next().map(u32::from);
    shared::has_words(&name, query) || symbol == query || same_code()
}

async fn glyphs(ctx: &ExtensionContext, state: &mut Value, how: Draw) -> Value {
    let title = "CSS.GG Glyphs";
    let loaded = match GLYPHS.load(ctx, 7 * 24, how.force, fetch(GLYPHS_URL, parse_glyphs)).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, title, &reason),
    };
    let categories = shared::list(&loaded.data);
    let top = shared::top(state);
    let query = ui::text(top, "q").to_owned();
    let chosen = Some(ui::text(top, "category")).filter(|slug| !slug.is_empty()).unwrap_or(FEATURED).to_owned();
    let search = |category: &str| {
        let inside = categories.iter().filter(|entry| category == "all" || entry["slug"] == category);
        let entries = inside.flat_map(|entry| shared::list(&entry["symbols"]).iter().enumerate().map(move |(at, symbol)| (entry, at, symbol)));
        entries.filter(|(.., symbol)| glyph_matches(symbol, &query)).collect::<Vec<_>>()
    };
    let mut found = search(&chosen);
    if found.is_empty() && !query.is_empty() {
        // The word may be in a category other than the chosen one.
        found = search("all");
    }
    let window = Window::of(state, found.len());
    let (mut view, mut rows) = (ui::View::default(), Vec::new());
    for (category, at, entry) in &found[window.start..window.end] {
        let (name, symbol) = (part(entry, 0), part(entry, 1));
        let first = symbol.chars().next().map(u32::from).unwrap_or_default();
        let html: String = symbol.chars().map(|c| format!("&#x{:X};", u32::from(c))).collect();
        let actions = vec![
            view.action("Paste Symbol", "paste", symbol),
            view.action("Copy Symbol", "copy", symbol),
            view.action("Copy HTML Entity", "copy", html),
            view.action("Open Character Page", "open", format!("https://www.compart.com/en/unicode/U+{first:04X}")),
            view.action("Open Author on GitHub", "open", AUTHOR),
        ];
        let id = format!("{}/{at}", ui::text(category, "slug"));
        rows.push((ui::text(category, "title").to_owned(), shared::tile(&id, name, &codes(symbol), as_picture(symbol), actions)));
    }
    let options = std::iter::once(("all".to_owned(), "All".to_owned()))
        .chain(categories.iter().map(|entry| (ui::text(entry, "slug").to_owned(), ui::text(entry, "title").to_owned())));
    let page = Page { title, placeholder: "Search symbols, such as arrow", chosen: &chosen, options: options.collect(), window, rows };
    how.reply(draw(view, state, page), loaded.stale.as_deref())
}

async fn deliver(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    let loaded = ICONS.load(ctx, 7 * 24, false, fetch(ICONS_URL, parse_icons)).await?;
    let icon = shared::list(&loaded.data).iter().find(|icon| data["name"] == part(icon, 1));
    let svg = part(icon.ok_or("This icon is no longer in the set")?, 2);
    if data["paste"] == true { shared::paste(ctx, svg).await } else { shared::copy(ctx, svg).await }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    shared::typing(op).await;
    let how = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => {
            if verb == "icon" {
                return deliver(ctx, &data).await;
            }
            if verb == "category" {
                shared::pick(state, "category", ui::text(&payload["formValues"], "value"));
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    Ok(if command == "css-gg" { icons(ctx, state, how).await } else { glyphs(ctx, state, how).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_listed_under_each_tag() {
        let icon = |name: &str, tags: &str| json!({"name": name, "tags": tags, "svg": "<svg><path/></svg>"});
        let source = json!({"b": icon("bell", "signs Alerts"), "list": [icon("add", "signs"), icon("../x", "signs")], "bad": 5});
        let icons = parse_icons(&source);
        let found: Vec<_> = icons.iter().map(|icon| (part(icon, 0), part(icon, 1))).collect();
        assert_eq!(found, [("alerts", "bell"), ("signs", "add"), ("signs", "bell")]);
        assert!(parse_icons(&json!("<html>")).is_empty());
    }

    #[test]
    fn featured_glyphs_come_first() {
        let category = |slug: &str| json!({"slug": slug, "title": capital(slug), "symbols": [{"name": "Heart", "symbol": "♥"}, {"name": "", "symbol": "x"}]});
        let found = parse_glyphs(&json!({"categories": {"category": [category("math"), category("arrows"), category("featured"), {"slug": "empty"}]}}));
        let slugs: Vec<_> = found.iter().map(|entry| ui::text(entry, "slug")).collect();
        assert_eq!(slugs, ["featured", "arrows", "math"]);
        assert_eq!(found[0]["symbols"], json!([["Heart", "♥"]]));
    }

    #[test]
    fn glyphs_are_found_by_name_symbol_and_code() {
        let command = json!(["Command key", "⌘"]);
        assert!(["", "KEY command", "⌘", "U+2318", "u+2318"].iter().all(|q| glyph_matches(&command, q)));
        assert!(!["heart", "U+", "U+zz", "ключ", "♥"].iter().any(|q| glyph_matches(&command, q)));
        assert_eq!([codes("⌘"), codes("1️⃣")], ["U+2318", "U+0031 U+FE0F U+20E3"]);
    }

    #[test]
    fn ascii_symbols_can_be_shown() {
        assert!(!as_picture("&").as_str().unwrap().is_ascii());
        assert_eq!(as_picture("⌘"), "⌘");
        assert!(as_picture("👨‍👩‍👧‍👦").is_object());
    }
}
