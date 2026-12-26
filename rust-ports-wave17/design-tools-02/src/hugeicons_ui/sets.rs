//! Where the icons come from: the free set, and the Pro service with the user's own key.
//!
//! The free set (Stroke Rounded, MIT License) is the file of the original extension. Pro icons are
//! only asked for with a key, and are kept in memory, not on the disk, unless the user saves one.
use crate::{
    files::{self, Public},
    kit::{self, text, Fault, UPSTREAM},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;

const API: &str = "https://api.hugeicons.com/v1";
const SERVICE: &str = "Hugeicons";
pub const PAGE: usize = 30;
pub const FREE_STYLE: &str = "stroke-rounded";
/// A style that few icons have must not lead to endless requests.
const PAGES_AT_ONCE: usize = 20;

pub const GROUPS: [(&str, &[(&str, &str)]); 3] = [
    ("Standard", &[("stroke-standard", "Stroke Standard"), ("solid-standard", "Solid Standard"), ("duotone-standard", "Duotone Standard")]),
    (
        "Rounded",
        &[
            (FREE_STYLE, "Stroke Rounded"),
            ("solid-rounded", "Solid Rounded"),
            ("duotone-rounded", "Duotone Rounded"),
            ("twotone-rounded", "Twotone Rounded"),
            ("bulk-rounded", "Bulk Rounded"),
        ],
    ),
    ("Sharp", &[("stroke-sharp", "Stroke Sharp"), ("solid-sharp", "Solid Sharp")]),
];

pub fn styles() -> impl Iterator<Item = (&'static str, &'static str)> {
    GROUPS.iter().flat_map(|(_, styles)| styles.iter().copied())
}

/// The name of a style as the service writes it now. Old names without a corner style are "rounded".
fn style(raw: &str) -> Option<&'static str> {
    let raw = raw.trim().to_lowercase();
    let old = ["bulk", "solid", "twotone", "duotone", "stroke"].contains(&raw.as_str()).then(|| format!("{raw}-rounded"));
    let name = old.unwrap_or(raw);
    styles().map(|(style, _)| style).find(|style| *style == name)
}

pub fn style_title(name: &str) -> &'static str {
    styles().find(|(style, _)| *style == name).map_or("All Styles", |(_, title)| title)
}

struct Meta {
    name: String,
    category: String,
    tags: Vec<String>,
    styles: Vec<&'static str>,
}

struct Free {
    meta: Meta,
    svg: String,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    #[serde(rename = "displayName")]
    display: String,
    svg: String,
}

/// One page of drawings.
pub struct Page {
    pub icons: Vec<Value>,
    pub page: usize,
    pub pages: usize,
    /// The search found something, although perhaps not in the style asked for.
    pub any: bool,
}

pub struct Question<'a> {
    pub query: &'a str,
    /// A style, or "default" for all.
    pub style: &'a str,
    pub page: usize,
    /// Names that are on the screen already.
    pub known: BTreeSet<String>,
}

fn normal(value: &str) -> String {
    value.to_lowercase().replace(['-', '_'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hyphened(words: &str) -> String {
    let words: String = words.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { ' ' }).collect();
    words.split_whitespace().collect::<Vec<_>>().join("-")
}

/// "Arrow Down 01" as "arrow-down-01"; without a usable title the name of the source decides.
fn slug(source: &str, display: &str) -> String {
    let slug = hyphened(&display.to_lowercase());
    if !slug.is_empty() {
        return slug;
    }
    let source = source.strip_suffix("Icon").unwrap_or(source);
    let (mut out, mut last) = (String::new(), ' ');
    for letter in source.chars() {
        let starts = letter.is_ascii_uppercase() && (last.is_ascii_lowercase() || last.is_ascii_digit());
        let number = last.is_ascii_alphabetic() && letter.is_ascii_digit() || last.is_ascii_digit() && letter.is_ascii_alphabetic();
        if starts || number {
            out.push('-');
        }
        out.push(letter);
        last = letter;
    }
    out.to_lowercase()
}

fn parse(raw: &str) -> Vec<Free> {
    let entries: BTreeMap<String, Entry> = serde_json::from_str(raw).unwrap_or_default();
    let mut icons = BTreeMap::new();
    for entry in entries.into_values().filter(|entry| entry.svg.contains("<svg")) {
        let name = slug(&entry.name, &entry.display);
        if name.is_empty() {
            continue;
        }
        let mut tags: Vec<String> = vec![];
        for word in normal(&format!("{name} {}", entry.display)).split(' ') {
            if !tags.iter().any(|tag| tag == word) {
                tags.push(word.into());
            }
        }
        let meta = Meta { name: name.clone(), category: "Free".into(), tags, styles: vec![FREE_STYLE] };
        icons.insert(name, Free { meta, svg: entry.svg });
    }
    icons.into_values().collect()
}

/// The free set. The first call downloads 12 MB; a search that is cancelled does not stop that,
/// so that typing on does not start it again.
async fn free(folder: PathBuf) -> Result<Arc<Vec<Free>>, Fault> {
    static KEPT: tokio::sync::Mutex<Option<Arc<Vec<Free>>>> = tokio::sync::Mutex::const_new(None);
    let work = async move {
        let mut kept = KEPT.lock().await;
        if let Some(icons) = &*kept {
            return Ok(icons.clone());
        }
        let source = Public {
            name: "hugeicons-metadata.json".into(),
            url: format!("{UPSTREAM}/hugeicons-ui/assets/hugeicons-metadata.json"),
            limit: 24 << 20,
            good: |raw| serde_json::from_str::<BTreeMap<String, Entry>>(raw).is_ok_and(|entries| !entries.is_empty()),
        };
        let raw = files::public(&folder, &source).await?;
        let icons = Arc::new(files::blocking(move || Ok(parse(&raw))).await?);
        *kept = Some(icons.clone());
        Ok(icons)
    };
    tokio::spawn(work).await.map_err(|_| Fault::from("The work was interrupted"))?
}

/// How well an icon fits, and whether it fits at all. The numbers are those of the original.
fn rank(meta: &Meta, query: &str) -> (usize, bool) {
    let (name, category) = (normal(&meta.name), normal(&meta.category));
    let words: Vec<&str> = name.split(' ').collect();
    let tags: Vec<String> = meta.tags.iter().map(|tag| normal(tag)).filter(|tag| !tag.is_empty()).collect();
    if query.is_empty() {
        return (0, false);
    }
    let whole = [
        (1000, name == query || name.replace(' ', "") == query.replace(' ', "")),
        (900, words.contains(&query)),
        (750, name.starts_with(query)),
        (650, words.iter().any(|word| word.starts_with(query))),
        (550, name.contains(query)),
        (500, tags.iter().any(|tag| tag == query)),
        (425, tags.iter().any(|tag| tag.starts_with(query))),
        (325, tags.iter().any(|tag| tag.contains(query))),
        (250, category == query),
        (175, category.contains(query)),
    ];
    let mut score: usize = whole.iter().filter(|(_, fits)| *fits).map(|(points, _)| points).sum();
    for token in query.split(' ') {
        let part = [
            (120, words.contains(&token)),
            (90, words.iter().any(|word| word.starts_with(token))),
            (55, name.contains(token)),
            (45, tags.iter().any(|tag| tag.contains(token))),
            (30, category.contains(token)),
        ];
        score += part.iter().find(|(_, fits)| *fits).map_or(0, |(points, _)| *points);
    }
    // Every rule that gives points is also a match.
    (score + 40usize.saturating_sub(meta.name.chars().count()), score > 0)
}

/// The best fits first. Without any fit all are kept only if `keep` says so: the service has already
/// chosen them, for reasons that their names do not show.
fn sorted<'a>(metas: impl Iterator<Item = &'a Meta>, query: &str, keep: bool) -> Vec<&'a Meta> {
    let query = normal(query);
    let mut ranked: Vec<(usize, bool, &Meta)> = metas.map(|meta| (meta, rank(meta, &query))).map(|(meta, (score, fits))| (score, fits, meta)).collect();
    if !keep || ranked.iter().any(|(_, fits, _)| *fits) {
        ranked.retain(|(_, fits, _)| *fits);
    }
    ranked.sort_by_key(|(score, _, meta)| (Reverse(*score), meta.name.chars().count(), meta.name.clone()));
    ranked.into_iter().map(|(.., meta)| meta).collect()
}

fn drawn(meta: &Meta, svg: &str, style: Option<&str>) -> Value {
    json!({"name": meta.name, "svg": svg, "style": style, "category": meta.category, "tags": meta.tags.iter().take(4).collect::<Vec<_>>(), "styles": meta.styles})
}

pub async fn free_page(folder: PathBuf, question: Question<'_>) -> Result<Page, Fault> {
    let icons = free(folder).await?;
    let (query, page) = (question.query.to_owned(), question.page.max(1));
    let locked = !["default", FREE_STYLE].contains(&question.style);
    let work = move || {
        let found = sorted(icons.iter().map(|icon| &icon.meta), &query, false);
        let any = !found.is_empty();
        if locked {
            return Ok(Page { icons: vec![], page: 1, pages: 1, any });
        }
        let drawings: HashMap<&str, &str> = icons.iter().map(|icon| (icon.meta.name.as_str(), icon.svg.as_str())).collect();
        let part = found.iter().skip((page - 1) * PAGE).take(PAGE);
        let part = part.filter_map(|meta| Some(drawn(meta, drawings.get(meta.name.as_str())?, None))).collect();
        Ok(Page { icons: part, page, pages: found.len().div_ceil(PAGE).max(1), any })
    };
    files::blocking(work).await.map_err(Fault::from)
}

/// The free drawing of an icon, if it has one.
pub async fn free_svg(folder: PathBuf, name: &str) -> Result<Option<String>, Fault> {
    Ok(free(folder).await?.iter().find(|icon| icon.meta.name == name).map(|icon| icon.svg.clone()))
}

fn items(answer: &Value) -> Vec<&Value> {
    let data = &answer["data"];
    let lists = [data, &data["items"], &data["results"], &data["icons"]];
    if let Some(list) = lists.into_iter().find_map(Value::as_array) {
        return list.iter().collect();
    }
    if data["name"].is_string() {
        return vec![data];
    }
    [&answer["results"], &answer["icons"]].into_iter().find_map(Value::as_array).map(|list| list.iter().collect()).unwrap_or_default()
}

fn meta(item: &Value) -> Option<Meta> {
    let name = kit::show(&item["name"]).trim().to_owned();
    let words = |raw: &Value| -> Vec<String> {
        let list = raw.as_array().map(|list| list.iter().map(kit::show).collect());
        let list: Vec<String> = list.unwrap_or_else(|| kit::show(raw).split(',').map(str::to_owned).collect());
        list.iter().map(|word| word.trim().to_owned()).filter(|word| !word.is_empty()).take(100).collect()
    };
    let mut styles: Vec<&'static str> = vec![];
    for style in kit::array(&item["styles"]).iter().filter_map(|raw| style(raw.as_str()?)) {
        if !styles.contains(&style) {
            styles.push(style);
        }
    }
    let usable = !name.is_empty() && name.len() <= 200 && ![".", ".."].contains(&name.as_str());
    usable.then(|| Meta { name, category: kit::show(&item["category"]), tags: words(&item["tags"]), styles })
}

fn pages(answer: &Value) -> Value {
    let places = [&answer["meta"], &answer["pagination"], &answer["data"]["meta"], &answer["data"]["pagination"]];
    places.into_iter().find(|place| place.is_object()).cloned().unwrap_or_default()
}

/// A request with the key, which goes only to the service and is not sent on by a redirect.
async fn ask(key: &str, url: &str) -> Result<web::Reply, Fault> {
    let request = || web::Request::get(url).bearer(key).header("x-api-key", key).limit(4 << 20).timeout(15);
    kit::read(request).await.map_err(|error| Fault::titled("No Connection", error))
}

async fn pro_metas(key: &str, query: &str, page: usize) -> Result<(Vec<Meta>, usize, usize), Fault> {
    let pairs = [("q", query), ("page", &page.to_string()), ("per_page", &PAGE.to_string()), ("sort", "relevance")];
    let mut reply = ask(key, &kit::address(&format!("{API}/search"), &pairs)).await?;
    if matches!(reply.status, 404 | 405) {
        reply = ask(key, &kit::address(&format!("{API}/icons"), &pairs)).await?;
    }
    let answer = kit::judge(&reply, SERVICE)?;
    let mut names = BTreeSet::new();
    let found: Vec<Meta> = items(&answer).into_iter().filter_map(meta).filter(|meta| names.insert(meta.name.clone())).collect();
    let numbers = pages(&answer);
    let number = |name: &str| Some(kit::count(&numbers[name])).filter(|number| *number > 0);
    let page = number("page").unwrap_or(page);
    Ok((found, page, number("total_pages").unwrap_or(1).max(page)))
}

/// A Pro drawing. An icon without the style asked for answers in its usual one, and without a style.
async fn pro_svg(key: String, name: String, wanted: Option<&'static str>) -> Result<(String, Option<&'static str>), Fault> {
    static KEPT: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
    let kept = || KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for style in [wanted, None].into_iter().skip(usize::from(wanted.is_none())) {
        let place = format!("{name}::{}", style.unwrap_or("default"));
        if let Some(svg) = kept().get(&place) {
            return Ok((svg.clone(), style));
        }
        let base = format!("{API}/icon/{}/svg", sdk::encode_component(&name));
        let reply = ask(&key, &style.map_or(base.clone(), |style| kit::address(&base, &[("style", style)]))).await?;
        if style.is_some() && matches!(reply.status, 400 | 404) {
            continue;
        }
        if !reply.ok() {
            return Err(kit::refused(reply.status, SERVICE));
        }
        let svg = reply.text();
        if !svg.contains("<svg") || svg.len() > 512 << 10 {
            return Err(kit::unreadable(SERVICE));
        }
        let mut kept = kept();
        if kept.len() > 2000 {
            kept.clear();
        }
        kept.insert(place, svg.clone());
        return Ok((svg, style));
    }
    Err(kit::refused(404, SERVICE))
}

pub async fn pro_page(key: &str, mut question: Question<'_>) -> Result<Page, Fault> {
    let wanted = style(question.style);
    let (mut page, mut any, mut chosen) = (question.page.max(1), false, vec![]);
    let mut total = page;
    for _ in 0..PAGES_AT_ONCE {
        let (found, at, all) = pro_metas(key, question.query, page).await?;
        any |= !found.is_empty();
        (page, total) = (at.max(page), all);
        let order: Vec<String> = sorted(found.iter(), question.query, true).into_iter().map(|meta| meta.name.clone()).collect();
        let mut found: HashMap<String, Meta> = found.into_iter().map(|meta| (meta.name.clone(), meta)).collect();
        let fits = |meta: &Meta| wanted.is_none_or(|style| meta.styles.contains(&style));
        let new = order.iter().filter_map(|name| found.remove(name)).filter(fits).filter(|meta| question.known.insert(meta.name.clone()));
        chosen.extend(new);
        if wanted.is_none() || chosen.len() >= PAGE || page >= total {
            break;
        }
        page += 1;
    }
    let names: Vec<String> = chosen.iter().map(|meta| meta.name.clone()).collect();
    let owned = key.to_owned();
    let drawings = kit::fan_out(names, 8, move |name| pro_svg(owned.clone(), name, wanted)).await;
    let mut icons = vec![];
    for (meta, drawing) in chosen.iter().zip(drawings) {
        match drawing {
            Ok((svg, style)) => icons.push(drawn(meta, &svg, style)),
            // One icon without a drawing is left out; these would happen to all of them.
            Err(fault) if matches!(fault.status, 401 | 403 | 429) => return Err(fault),
            Err(_) => {}
        }
    }
    if icons.is_empty() && !chosen.is_empty() {
        return Err(Fault::titled("The Drawings Are Missing", "Hugeicons found icons but did not send their drawings. Try again later."));
    }
    Ok(Page { icons, page, pages: total.max(page), any })
}

/// The drawings of one icon in every style that the service has.
pub async fn pro_styles(key: &str, name: &str) -> Result<Vec<(&'static str, String)>, Fault> {
    let (key, name) = (key.to_owned(), name.to_owned());
    let all: Vec<&'static str> = styles().map(|(style, _)| style).collect();
    let answers = kit::fan_out(all.clone(), 5, move |style| pro_svg(key.clone(), name.clone(), Some(style))).await;
    let (mut found, mut problem) = (vec![], None);
    for (style, answer) in all.into_iter().zip(answers) {
        match answer {
            Ok((svg, _)) => found.push((style, svg)),
            Err(fault) if fault.status == 404 => {}
            Err(fault) => problem = Some(fault),
        }
    }
    match problem {
        Some(fault) if found.is_empty() => Err(fault),
        _ => Ok(found),
    }
}

/// Whether a stored or chosen value is one of the styles.
pub fn known_style(raw: &Value) -> Option<&'static str> {
    style(raw.as_str()?)
}

/// An icon as tooltip text.
pub fn tooltip(icon: &Value) -> String {
    let list = |name: &str| kit::array(&icon[name]).iter().map(kit::show).collect::<Vec<_>>();
    let (tags, styles) = (list("tags"), list("styles"));
    let mut lines = vec![text(icon, "name").to_owned()];
    if !text(icon, "category").is_empty() {
        lines.push(format!("Category: {}", text(icon, "category")));
    }
    if !tags.is_empty() {
        lines.push(format!("Tags: {}", tags.join(", ")));
    }
    let only = if let [only] = styles.as_slice() { only.as_str() } else { "default" };
    lines.push(format!("Preview: {}", style_title(icon["style"].as_str().unwrap_or(only))));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(name: &str, tags: &[&str]) -> Meta {
        Meta { name: name.into(), category: "Free".into(), tags: tags.iter().map(|tag| (*tag).to_owned()).collect(), styles: vec![] }
    }

    #[test]
    fn slugs_equal_the_original() {
        for (source, display, expected) in [
            ("X", "Arrow Down 01", "arrow-down-01"),
            ("X", " A/B  Test! ", "a-b-test"),
            ("ArrowDown01Icon", "Стрелка", "arrow-down-01"),
            ("ThreeDViewIcon", "", "three-dview"),
            ("4KIcon", "", "4-k"),
        ] {
            assert_eq!(slug(source, display), expected, "{source} {display}");
        }
    }

    #[test]
    fn the_free_set_is_read() {
        let raw = r##"{"AbacusIcon":{"name":"AbacusIcon","displayName":"Abacus","svg":"<svg/>","reactComponent":"x"},"B":{"name":"B","displayName":"Home 01","svg":""}}"##;
        let icons = parse(raw);
        assert_eq!((icons.len(), icons[0].meta.name.as_str(), icons[0].meta.tags.as_slice()), (1, "abacus", ["abacus".to_owned()].as_slice()));
        assert!(parse("[]").is_empty() && parse("").is_empty());
    }

    #[test]
    fn the_best_names_come_first() {
        let icons = [icon("smart-home", &["smart", "home"]), icon("home-01", &["home", "01"]), icon("chromecast", &["tv"]), icon("home", &["home"]), icon("ear", &[])];
        let names = |query, keep| sorted(icons.iter(), query, keep).into_iter().map(|meta| meta.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("Home", false), ["home", "home-01", "smart-home"]);
        // The inside of a word counts too, as in the original.
        assert_eq!(names("rome", false), ["chromecast"]);
        assert_eq!(names("tv", false), ["chromecast"]);
        assert!(names("ж👋", false).is_empty());
        assert_eq!(names("ж👋", true).len(), 5);
        // 1000 + 900 + 750 + 650 + 550 + 500 + 425 + 325, then 120 for the word and 36 for the length.
        assert_eq!(rank(&icons[3], "home"), (5256, true));
    }

    #[test]
    fn answers_of_the_service_have_several_shapes() {
        let one = json!({"name": "a"});
        for answer in [json!({"data": [one]}), json!({"data": {"items": [one]}}), json!({"data": {"icons": [one]}}), json!({"data": one}), json!({"results": [one]}), json!({"icons": [one]})] {
            assert_eq!(items(&answer).len(), 1, "{answer}");
        }
        assert!(items(&json!([])).is_empty() && items(&json!({"data": 5})).is_empty());
        assert_eq!(pages(&json!({"data": {"pagination": {"total_pages": 3}}}))["total_pages"], 3);
        let found = meta(&json!({"name": " a ", "tags": "x, y,", "styles": ["bulk", "solid-sharp", "bulk-rounded", "odd", 5]})).unwrap();
        assert_eq!((found.name.as_str(), found.tags.len(), found.styles.as_slice()), ("a", 2, ["bulk-rounded", "solid-sharp"].as_slice()));
        assert!(meta(&json!({"name": ""})).is_none() && meta(&json!({"name": ".."})).is_none() && meta(&json!(1)).is_none());
    }

    #[test]
    fn styles_have_titles() {
        assert_eq!(styles().count(), 10);
        assert_eq!((style_title("bulk-rounded"), style_title("default")), ("Bulk Rounded", "All Styles"));
        assert_eq!(tooltip(&json!({"name": "a", "styles": ["solid-sharp"], "tags": ["b"], "category": "C"})), "a\nCategory: C\nTags: b\nPreview: Solid Sharp");
    }
}
