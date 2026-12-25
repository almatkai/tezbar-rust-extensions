//! The lists and files of thesvg.org. The lists are kept in memory, because every letter that is
//! typed searches them again.
use super::format;
use crate::kit::{self, Fault};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;

pub const BASE: &str = "https://thesvg.org";
const SERVICE: &str = "theSVG";
const FRESH: Duration = Duration::from_secs(3600);
/// The list of all brands has almost 3 MB and grows.
const LARGEST_LIST: usize = 16 * 1024 * 1024;
/// The set that is shown before anything is typed, and how much of it.
const FIRST_SET: &str = "launch";
const FIRST_COUNT: usize = 48;
const MOST_SIMILAR: usize = 40;
/// Drawings that are fetched at the same time.
const AT_ONCE: usize = 12;
const MOST_KEPT: usize = 1500;
/// All small pictures of a view together must stay far below what a view may weigh.
const PICTURE_BUDGET: usize = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Set {
    Brands,
    Flags,
    Ui,
}

impl Set {
    pub fn named(name: &str) -> Self {
        match name {
            "ui" => Self::Ui,
            "flags" => Self::Flags,
            _ => Self::Brands,
        }
    }
}

/// A list that is fetched once an hour. The lock also joins requests for the same list.
struct Shared(tokio::sync::Mutex<Option<(Instant, Arc<Value>)>>);

impl Shared {
    const fn new() -> Self {
        Self(tokio::sync::Mutex::const_new(None))
    }

    async fn get(&self, path: &str, read: fn(Value) -> Option<Value>) -> Result<Arc<Value>, Fault> {
        let mut kept = self.0.lock().await;
        if let Some((_, list)) = kept.as_ref().filter(|(since, _)| since.elapsed() < FRESH) {
            return Ok(list.clone());
        }
        let reply = web::Request::get(format!("{BASE}{path}")).limit(LARGEST_LIST).timeout(30).send().await?;
        let list = read(kit::judge(&reply, SERVICE)?).ok_or_else(|| kit::unreadable(SERVICE))?;
        let list = Arc::new(list);
        *kept = Some((Instant::now(), list.clone()));
        Ok(list)
    }
}

fn texts(value: &Value) -> Vec<String> {
    kit::array(value).iter().take(100).map(kit::show).filter(|text| !text.is_empty()).collect()
}

/// "#003425", unless it is black, white or no color.
fn visible_hex(hex: &str) -> String {
    let hex = hex.trim_start_matches('#').to_lowercase();
    let good = matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()) && !matches!(hex.as_str(), "fff" | "ffffff" | "000" | "000000");
    if good { format!("#{hex}") } else { String::new() }
}

fn read_registry(mut list: Value) -> Option<Value> {
    let entry = |raw: Value| {
        let slug = raw["slug"].as_str().filter(|slug| !slug.is_empty() && slug.len() < 200)?;
        let paths = raw["variants"].as_object().into_iter().flatten().take(30);
        // A path that leaves the site or its folders is no path of a drawing.
        let good = |path: &str| path.starts_with('/') && !path.starts_with("//") && !path.contains("..") && !path.contains(['?', '#', '\\', '"', ' ']);
        let variants: serde_json::Map<String, Value> = paths.filter(|(_, path)| path.as_str().is_some_and(good)).map(|(name, path)| (name.clone(), path.clone())).collect();
        Some(json!({
            "slug": slug, "title": kit::show_or(&raw["title"], slug), "aliases": texts(&raw["aliases"]), "categories": texts(&raw["categories"]),
            "hex": visible_hex(kit::text(&raw, "hex")), "license": kit::show(&raw["license"]), "variants": variants,
            "url": web::safe_link(kit::text(&raw, "url")).unwrap_or_default(),
        }))
    };
    Some(Value::Array(std::mem::take(list.as_array_mut()?).into_iter().filter_map(entry).collect()))
}

fn read_ui(list: Value) -> Option<Value> {
    let looks: Vec<String> = texts(&list["looks"]).into_iter().filter(|look| look.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).collect();
    let entry = |raw: &Value| {
        let slug = raw["slug"].as_str().filter(|slug| !slug.is_empty() && slug.len() < 200)?;
        Some(json!({"slug": slug, "title": kit::show_or(&raw["title"], slug), "category": kit::show(&raw["category"]), "tags": texts(&raw["tags"]), "set": raw["set"]}))
    };
    let icons: Vec<Value> = list["icons"].as_array()?.iter().filter_map(entry).collect();
    (!looks.is_empty()).then(|| json!({"looks": looks, "icons": icons}))
}

async fn registry() -> Result<Arc<Value>, Fault> {
    static LIST: Shared = Shared::new();
    LIST.get("/api/icons-full.json", read_registry).await
}

pub async fn ui() -> Result<Arc<Value>, Fault> {
    static LIST: Shared = Shared::new();
    LIST.get("/api/ui-icons.json", read_ui).await
}

pub async fn categories() -> Result<Value, Fault> {
    static LIST: Shared = Shared::new();
    let list = LIST.get("/api/categories.json", |list| list["categories"].is_array().then(|| list["categories"].clone())).await?;
    Ok(list.as_ref().clone())
}

fn has(values: &Value, matches: impl Fn(&str) -> bool) -> bool {
    kit::array(values).iter().filter_map(Value::as_str).any(|value| matches(&value.to_lowercase()))
}

fn is_flag(icon: &Value) -> bool {
    kit::array(&icon["categories"]).iter().any(|category| category == "Flags")
}

/// The title, the slug and all other names of an icon.
fn names(icon: &Value) -> Vec<String> {
    let own = ["title", "slug"].map(|key| kit::text(icon, key).to_lowercase());
    own.into_iter().chain(kit::array(&icon["aliases"]).iter().map(|alias| kit::show(alias).to_lowercase())).collect()
}

/// Brands of a category with `query` in a name or a category. Flags have their own command, so
/// they only appear when their category is chosen.
fn find_brands(list: &Value, query: &str, category: &str, limit: usize) -> Vec<Value> {
    let (query, category) = (query.to_lowercase(), category.to_lowercase());
    let found = kit::array(list).iter().filter(|icon| category == "flags" || !is_flag(icon));
    let found = found.filter(|icon| query.is_empty() || names(icon).iter().any(|name| name.contains(&query)) || has(&icon["categories"], |name| name.contains(&query)));
    found.filter(|icon| category == "all" || has(&icon["categories"], |name| name == category)).take(limit).cloned().collect()
}

pub async fn brands(query: &str, category: &str, limit: usize) -> Result<Vec<Value>, Fault> {
    Ok(find_brands(registry().await?.as_ref(), query, category, limit))
}

/// The brand with exactly this name, or else the first result of a search.
fn find_best(list: &Value, query: &str) -> Option<Value> {
    let query = query.to_lowercase();
    let exact = |icon: &&Value| !is_flag(icon) && names(icon).contains(&query);
    kit::array(list).iter().find(exact).cloned().or_else(|| find_brands(list, &query, "all", 1).pop())
}

pub async fn best(query: &str) -> Result<Option<Value>, Fault> {
    Ok(find_best(registry().await?.as_ref(), query))
}

/// Flags by name. Whole names such as a country code or an emoji come first.
fn find_flags(list: &Value, query: &str) -> Vec<Value> {
    let flags = kit::array(list).iter().filter(|icon| is_flag(icon));
    if query.is_empty() {
        return flags.cloned().collect();
    }
    let (mut exact, mut partial) = (vec![], vec![]);
    for flag in flags {
        let names = names(flag);
        if names.iter().any(|name| name == query) {
            exact.push(flag.clone());
        } else if names.iter().any(|name| name.contains(query)) {
            partial.push(flag.clone());
        }
    }
    exact.append(&mut partial);
    exact
}

pub async fn flags(query: &str) -> Result<Vec<Value>, Fault> {
    Ok(find_flags(registry().await?.as_ref(), query))
}

/// UI icons by title, then by word of the title, slug, category and tags.
pub fn find_ui(manifest: &Value, query: &str, limit: usize) -> Vec<Value> {
    let icons = kit::array(&manifest["icons"]).iter();
    let title = |icon: &Value| kit::text(icon, "title").to_lowercase();
    if query.is_empty() {
        let mut first: Vec<&Value> = icons.filter(|icon| icon["set"] == FIRST_SET).collect();
        first.sort_by_cached_key(|icon| title(icon));
        return first.into_iter().take(FIRST_COUNT).cloned().collect();
    }
    let rank = |icon: &Value| {
        let title = title(icon);
        if title.starts_with(query) {
            Some(0)
        } else if title.split_whitespace().any(|word| word.starts_with(query)) {
            Some(1)
        } else if title.contains(query) || kit::text(icon, "slug").contains(query) {
            Some(2)
        } else if kit::text(icon, "category").to_lowercase().contains(query) {
            Some(3)
        } else {
            has(&icon["tags"], |tag| tag.contains(query)).then_some(4)
        }
    };
    let mut found: Vec<(i32, String, &Value)> = icons.filter_map(|icon| Some((rank(icon)?, title(icon), icon))).collect();
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    found.into_iter().take(limit).map(|(_, _, icon)| icon.clone()).collect()
}

/// Icons that share tags or the category with one icon, the most alike first.
pub fn similar(manifest: &Value, slug: &str) -> Vec<Value> {
    let icons = kit::array(&manifest["icons"]);
    let Some(base) = icons.iter().find(|icon| icon["slug"] == slug) else { return vec![] };
    let score = |icon: &Value| {
        let shared = kit::array(&icon["tags"]).iter().filter_map(Value::as_str).filter(|tag| has(&base["tags"], |own| own == tag.to_lowercase())).count();
        shared * 2 + usize::from(icon["category"] == base["category"])
    };
    let mut found: Vec<(usize, &Value)> = icons.iter().filter(|icon| icon["slug"] != slug).map(|icon| (score(icon), icon)).filter(|(score, _)| *score > 0).collect();
    found.sort_by_cached_key(|(score, icon)| (std::cmp::Reverse(*score), kit::text(icon, "title").to_lowercase()));
    found.into_iter().take(MOST_SIMILAR).map(|(_, icon)| icon.clone()).collect()
}

/// Everything the page of one icon shows. Flags and UI icons also get their files.
pub async fn about(set: Set, slug: &str) -> Result<Value, Fault> {
    let gone = || Fault::titled("Icon Not Found", "theSVG does not list this icon any more.");
    let list = if set == Set::Ui { ui().await? } else { registry().await? };
    let icons = if set == Set::Ui { &list["icons"] } else { list.as_ref() };
    let mut icon = kit::array(icons).iter().find(|icon| icon["slug"] == slug).cloned().ok_or_else(gone)?;
    let title = kit::text(&icon, "title").to_owned();
    if set == Set::Ui {
        let looks = kit::array(&list["looks"]);
        icon["text"] = json!(format!("{title} is a {} UI icon, drawn in {} looks.", kit::text(&icon, "category").to_lowercase(), looks.len()));
        icon["files"] = looks.iter().map(|look| json!({"name": look, "url": ui_url(slug, &kit::show(look))})).collect();
    } else if set == Set::Flags {
        let names: Vec<String> = icon["variants"].as_object().into_iter().flat_map(|variants| variants.keys().cloned()).collect();
        icon["text"] = json!(format!("Flag of {title}, in {} shapes.", names.len()));
        icon["files"] = names.iter().map(|name| json!({"name": name, "url": url(&icon, name)})).collect();
        icon["tags"] = kit::array(&icon["aliases"]).iter().take(8).cloned().collect();
    }
    Ok(icon)
}

/// The path of a variant. The names of the files do not always follow the names of the variants.
fn path(icon: &Value, variant: &str) -> String {
    let known = icon["variants"][variant].as_str().map(str::to_owned);
    known.unwrap_or_else(|| format!("/icons/{}/{}.svg", sdk::encode_component(kit::text(icon, "slug")), sdk::encode_component(variant)))
}

pub fn url(icon: &Value, variant: &str) -> String {
    format!("{BASE}{}", path(icon, variant))
}

pub fn cdn(icon: &Value, variant: &str) -> String {
    format!("https://cdn.jsdelivr.net/gh/glincker/thesvg@main/public{}", path(icon, variant))
}

pub fn ui_url(slug: &str, look: &str) -> String {
    format!("{BASE}/ui/{}/{}.svg", sdk::encode_component(slug), sdk::encode_component(look))
}

pub fn ui_cdn(slug: &str, look: &str) -> String {
    format!("https://cdn.jsdelivr.net/npm/@thesvg/ui/dist/svg/{}/{}.svg", sdk::encode_component(slug), sdk::encode_component(look))
}

pub fn page(set: Set, slug: &str) -> String {
    format!("{BASE}/{}/{}", if set == Set::Ui { "ui" } else { "icon" }, sdk::encode_component(slug))
}

/// The text of a drawing.
pub async fn svg(url: &str) -> Result<String, Fault> {
    static KEPT: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    let kept = KEPT.lock().ok().and_then(|kept| kept.as_ref()?.get(url).cloned());
    if let Some(svg) = kept {
        return Ok(svg);
    }
    let reply = web::Request::get(url).send().await?;
    if !reply.ok() {
        return Err(Fault::titled("SVG Not Available", format!("theSVG did not deliver this file (HTTP {}).", reply.status)));
    }
    let text = reply.text();
    if !text.contains("<svg") {
        return Err(Fault::titled("SVG Not Available", "theSVG sent something that is not a drawing."));
    }
    if let Ok(mut kept) = KEPT.lock() {
        let kept = kept.get_or_insert_with(HashMap::new);
        if kept.len() >= MOST_KEPT {
            kept.clear();
        }
        if text.len() < 100_000 {
            kept.insert(url.to_owned(), text.clone());
        }
    }
    Ok(text)
}

/// The variant that the user prefers; the default one when this brand does not have it.
pub async fn preferred(icon: &Value, payload: &Value) -> Result<String, Fault> {
    let wanted = kit::text(&payload["preferences"], "defaultVariant");
    svg(&url(icon, if icon["variants"][wanted].is_string() { wanted } else { "default" })).await
}

/// A UI icon as a picture for bright and one for dark windows: these icons have the color of the
/// text around them, which a picture does not know.
pub async fn preview(url: &str) -> Option<Value> {
    let svg = svg(url).await.ok()?;
    Some(json!({"source": {"light": format::picture(&svg, "#1a1a1a"), "dark": format::picture(&svg, "#f2f2f2")}}))
}

/// The same for a text, which cannot hold two pictures: a gray that both windows show.
pub async fn plain_preview(url: &str) -> Result<String, Fault> {
    Ok(format!("![]({})", format::picture(&svg(url).await?, "#808080")))
}

/// Adds previews to UI icons. One that cannot be loaded, or that would make the view too heavy,
/// keeps its plain address.
pub async fn with_previews(icons: Vec<Value>, look: &str) -> Vec<Value> {
    let look = look.to_owned();
    let work = move |mut icon: Value| {
        let url = ui_url(kit::text(&icon, "slug"), &look);
        async move {
            icon["preview"] = preview(&url).await.unwrap_or_default();
            icon
        }
    };
    let mut icons = kit::fan_out(icons, AT_ONCE, work).await;
    let mut left = PICTURE_BUDGET;
    for icon in &mut icons {
        let size = ["light", "dark"].map(|theme| kit::text(&icon["preview"]["source"], theme).len()).iter().sum();
        match left.checked_sub(size) {
            Some(rest) => left = rest,
            None => icon["preview"] = Value::Null,
        }
    }
    icons
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Value {
        let brand = |slug: &str, title: &str, categories: Value| json!({"slug": slug, "title": title, "aliases": [format!("{title} Inc")], "categories": categories, "hex": "003425", "variants": {"default": format!("/icons/{slug}/color.svg")}});
        read_registry(json!([
            brand("11x", "11x", json!(["AI"])),
            brand("x", "X", json!(["Social"])),
            brand("flag-fr", "France", json!(["Flags"])),
            brand("flag-frx", "Afrique 🌍", json!(["Flags"])),
            {"slug": "bad", "hex": "ffffff", "variants": {"default": "https://evil.org/x.svg", "up": "/../x.svg", "mono": "/icons/bad/mono.svg"}, "url": "javascript:x"},
            {"title": "no slug"}, null,
        ]))
        .unwrap()
    }

    fn slugs(found: &[Value]) -> Vec<&str> {
        found.iter().map(|icon| kit::text(icon, "slug")).collect()
    }

    #[test]
    fn brands_are_searched_without_flags() {
        let list = list();
        assert_eq!(slugs(&find_brands(&list, "", "all", 9)), ["11x", "x", "bad"]);
        assert_eq!(slugs(&find_brands(&list, "X", "all", 9)), ["11x", "x"]);
        assert_eq!(slugs(&find_brands(&list, "", "social", 9)), ["x"]);
        assert_eq!(slugs(&find_brands(&list, "fr", "Flags", 9)), ["flag-fr", "flag-frx"]);
        assert_eq!(find_best(&list, "x").map(|icon| icon["slug"].clone()), Some(json!("x")));
        assert_eq!(find_best(&list, "11").map(|icon| icon["slug"].clone()), Some(json!("11x")));
        assert_eq!(find_best(&list, "нет"), None);
    }

    #[test]
    fn whole_names_of_flags_come_first() {
        let list = list();
        assert_eq!(slugs(&find_flags(&list, "france")), ["flag-fr"]);
        assert_eq!(slugs(&find_flags(&list, "afrique 🌍")), ["flag-frx"]);
        assert_eq!(slugs(&find_flags(&list, "flag-frx")), ["flag-frx"]);
        assert_eq!(find_flags(&list, "").len(), 2);
    }

    #[test]
    fn paths_stay_on_the_site() {
        let list = list();
        let bad = &list[4];
        assert_eq!((kit::text(bad, "hex"), kit::text(bad, "url"), bad["variants"].as_object().map(|v| v.len())), ("", "", Some(1)));
        assert_eq!(url(bad, "default"), "https://thesvg.org/icons/bad/default.svg");
        assert_eq!(url(&list[0], "default"), "https://thesvg.org/icons/11x/color.svg");
        assert_eq!(kit::text(&list[0], "hex"), "#003425");
        assert!(read_registry(json!({"error": 1})).is_none());
    }

    #[test]
    fn ui_icons_are_ranked() {
        let icon = |slug: &str, title: &str, category: &str, tags: Value, set: &str| json!({"slug": slug, "title": title, "category": category, "tags": tags, "set": set});
        let manifest = read_ui(json!({"looks": ["outline", "../x", "fill"], "icons": [
            icon("t", "Tagged", "Misc", json!(["Bell"]), "x"), icon("b", "Zoo Bell", "Misc", json!([]), "launch"), icon("c", "Cat", "Bells", json!([]), "launch"),
            icon("a", "Bell", "Misc", json!(["ring", "bell"]), "launch"), icon("doorbell", "Doorbell", "Home", json!([]), "x"),
        ]}))
        .unwrap();
        assert_eq!(manifest["looks"], json!(["outline", "fill"]));
        assert_eq!(slugs(&find_ui(&manifest, "bell", 9)), ["a", "b", "doorbell", "c", "t"]);
        assert_eq!(slugs(&find_ui(&manifest, "", 9)), ["a", "c", "b"]);
        assert_eq!(slugs(&similar(&manifest, "a")), ["t", "b"]);
        assert!(similar(&manifest, "nope").is_empty());
        assert!(read_ui(json!({"icons": []})).is_none());
    }
}
