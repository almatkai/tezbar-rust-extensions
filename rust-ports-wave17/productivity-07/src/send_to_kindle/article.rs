//! Finds the article on a page: menus, comments and advertising go, the text stays. The idea is that
//! of reader views: paragraphs give points to the elements around them, and the best one wins.
use crate::html::{self, Converter};
use ego_tree::{NodeId, NodeRef};
use scraper::{node::{Element, Node}, ElementRef, Html};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_port_kit::ui;
use url::Url;

/// Less text than this, and the search is repeated with less cleaning.
const ENOUGH: usize = 500;
const MOST_SELECTORS: usize = 400;

pub struct Article {
    pub title: String,
    pub markdown: String,
    pub language: String,
    /// Filters that are not valid CSS.
    pub invalid: usize,
}

fn named(node: &NodeRef<Node>, names: &[&str]) -> bool {
    node.value().as_element().is_some_and(|element| names.contains(&element.name()))
}

fn length(node: NodeRef<Node>) -> usize {
    html::line(node).chars().count()
}

fn names_of(element: &Element) -> String {
    format!("{} {}", element.attr("class").unwrap_or_default(), element.attr("id").unwrap_or_default()).to_lowercase()
}

const GOOD: [&str; 8] = ["article", "body", "content", "entry", "main", "post", "story", "text"];
const BAD: [&str; 27] = [
    "advert", "banner", "breadcrumb", "comment", "consent", "cookie", "disqus", "footer", "masthead", "menu", "modal", "newsletter", "outbrain", "pagination", "popup", "promo", "recommend", "related",
    "share", "sharing", "sidebar", "social", "sponsor", "subscribe", "taboola", "toolbar", "widget",
];

fn is_bad(names: &str) -> bool {
    BAD.iter().any(|word| names.contains(word)) || names.split(|c: char| !c.is_alphanumeric()).any(|word| matches!(word, "ad" | "ads" | "nav"))
}

/// What the names of an element say about it.
fn weight(element: &Element) -> f64 {
    let names = names_of(element);
    let good = GOOD.iter().any(|word| names.contains(word));
    f64::from(u8::from(good)) * 25.0 - f64::from(u8::from(is_bad(&names))) * 25.0
}

fn is_hidden(element: &Element) -> bool {
    let style: String = element.attr("style").unwrap_or_default().to_lowercase().split_whitespace().collect();
    let role = element.attr("role").unwrap_or_default();
    element.attr("hidden").is_some()
        || element.attr("aria-hidden") == Some("true")
        || style.contains("display:none")
        || style.contains("visibility:hidden")
        || ["menu", "menubar", "navigation", "complementary", "dialog", "alertdialog", "alert"].contains(&role)
}

/// The share of the text that is links.
fn links(node: NodeRef<Node>, all: usize) -> f64 {
    if all == 0 {
        return 0.0;
    }
    let linked: usize = node.descendants().filter(|part| named(part, &["a"])).map(length).sum();
    ratio(linked, all)
}

fn ratio(part: usize, all: usize) -> f64 {
    let number = |value: usize| f64::from(u32::try_from(value).unwrap_or(u32::MAX));
    number(part) / number(all.max(1))
}

fn detach(page: &mut Html, ids: Vec<NodeId>) {
    for id in ids {
        if let Some(mut node) = page.tree.get_mut(id) {
            node.detach();
        }
    }
}

/// Removes what the user filters out. Returns how many of the filters are not valid.
fn filter(page: &mut Html, filters: &[String]) -> usize {
    let (mut found, mut invalid) = (vec![], 0);
    for css in filters {
        match html::selector(css) {
            Some(css) => found.extend(page.select(&css).filter(|element| !matches!(element.value().name(), "html" | "body")).map(|element| element.id())),
            None => invalid += 1,
        }
    }
    detach(page, found);
    invalid
}

/// Removes what is never part of an article, and with `strict` also what only looks like it.
fn clean(page: &mut Html, strict: bool) {
    let dropped = ["script", "style", "noscript", "template", "iframe", "object", "embed", "nav", "footer", "aside", "button", "input", "select", "textarea", "svg", "canvas", "dialog", "link", "meta"];
    let mut found = vec![];
    for node in page.tree.root().descendants() {
        let Some(element) = node.value().as_element() else { continue };
        if matches!(element.name(), "html" | "body") {
            continue;
        }
        let names = names_of(element);
        let suspect = strict && !matches!(element.name(), "article" | "main" | "a" | "p" | "img" | "td" | "tr" | "table") && is_bad(&names) && !GOOD.iter().any(|word| names.contains(word));
        if dropped.contains(&element.name()) || is_hidden(element) || suspect {
            found.push(node.id());
        }
    }
    detach(page, found);
}

/// The elements that make up the article.
fn best(page: &Html) -> Vec<NodeId> {
    let mut scores: HashMap<NodeId, f64> = HashMap::new();
    let start = |node: &NodeRef<Node>| {
        let base = match node.value().as_element().map(Element::name) {
            Some("div" | "article" | "main") => 5.0,
            Some("pre" | "td" | "blockquote" | "section") => 3.0,
            Some("ol" | "ul" | "dl" | "li" | "form" | "address") => -3.0,
            Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "th") => -5.0,
            _ => 0.0,
        };
        base + node.value().as_element().map_or(0.0, weight)
    };
    for node in page.tree.root().descendants() {
        let bare = named(&node, &["div", "section"]) && !node.descendants().skip(1).any(|part| named(&part, &["div", "p", "section", "table", "ul", "ol", "pre", "blockquote"]));
        if !bare && !named(&node, &["p", "pre", "td", "blockquote"]) {
            continue;
        }
        let text = html::line(node);
        let count = text.chars().count();
        if count < 25 {
            continue;
        }
        let points = 1.0 + ratio(text.matches([',', '，', '、', '،']).count(), 1) + ratio(count, 100).min(3.0);
        for (level, up) in node.ancestors().filter(|up| up.value().is_element() && !named(up, &["html"])).take(6).enumerate() {
            let share = match level {
                0 => 1.0,
                1 => 2.0,
                level => ratio(level * 3, 1),
            };
            *scores.entry(up.id()).or_insert_with(|| start(&up)) += points / share;
        }
    }
    for (id, score) in &mut scores {
        if let Some(node) = page.tree.get(*id) {
            *score *= 1.0 - links(node, length(node));
        }
    }
    let order = page.tree.root().descendants().filter_map(|node| Some((node, *scores.get(&node.id())?)));
    let Some((mut top, high)) = order.reduce(|best, next| if next.1 > best.1 { next } else { best }) else {
        return html::first(page.root_element(), "body").map(|body| body.id()).into_iter().collect();
    };
    // A page that marks its article knows best, as long as the rest of it is text as well.
    if let Some(marked) = top.ancestors().find(|up| named(up, &["article"])) {
        let count = length(marked);
        if links(marked, count) < 0.35 && count < length(top).saturating_mul(4) {
            top = marked;
        }
    }
    let class = |node: &NodeRef<Node>| node.value().as_element().and_then(|element| element.attr("class")).unwrap_or_default().to_owned();
    let limit = (high * 0.2).max(10.0);
    let Some(parent) = top.parent().filter(|_| !named(&top, &["article", "body", "main"])) else { return vec![top.id()] };
    let wanted = parent.children().filter(|node| {
        if node.id() == top.id() {
            return true;
        }
        let same = !class(node).is_empty() && class(node) == class(&top);
        let score = scores.get(&node.id()).copied().unwrap_or_default() + if same { high * 0.2 } else { 0.0 };
        let count = length(*node);
        score >= limit || (named(node, &["p"]) && count > 80 && links(*node, count) < 0.25)
    });
    wanted.map(|node| node.id()).collect()
}

/// Removes link lists, empty boxes and the repeated title from the article.
fn tidy(page: &mut Html, article: &[NodeId], title: &str) {
    let mut found = vec![];
    let mut repeated = false;
    let all: usize = article.iter().filter_map(|id| page.tree.get(*id)).map(length).sum();
    for node in article.iter().filter_map(|id| page.tree.get(*id)).flat_map(|node| node.descendants().skip(1)) {
        let Some(element) = node.value().as_element() else { continue };
        if !repeated && matches!(element.name(), "h1" | "h2") && !title.is_empty() && html::line(node).to_lowercase() == title.to_lowercase() {
            repeated = true;
            found.push(node.id());
            continue;
        }
        if !matches!(element.name(), "div" | "section" | "header" | "ul" | "ol" | "form" | "fieldset") || node.ancestors().any(|up| named(&up, &["figure", "table", "pre", "code"])) {
            continue;
        }
        let count = length(node);
        if count.saturating_mul(2) > all && count > 0 {
            continue;
        }
        let density = links(node, count);
        let has = |names: &[&str]| node.descendants().any(|part| named(&part, names));
        let useless = if matches!(element.name(), "ul" | "ol") {
            density > 0.8 || (density > 0.4 && weight(element) < 0.0)
        } else {
            let empty = count < 25 && !has(&["img", "picture", "pre", "table", "hr", "h1", "h2", "h3", "h4"]);
            let short = count < 1000;
            short && (empty && density > 0.3 || count == 0 && !has(&["img", "hr"]) || density > 0.5 && !has(&["img", "pre"]) || density > 0.2 && weight(element) < 0.0)
        };
        if useless {
            found.push(node.id());
        }
    }
    detach(page, found);
}

fn meta(page: &Html, css: &str) -> Option<String> {
    let value = ui::clean_line(html::first(page.root_element(), css)?.attr("content")?, 300);
    (!value.is_empty()).then_some(value)
}

/// The title of the article, without the name of the site when the page says it that way.
fn title(page: &Html) -> String {
    let own = meta(page, "meta[property='og:title']").or_else(|| meta(page, "meta[name='twitter:title']"));
    let text = |css: &str| html::first(page.root_element(), css).map(|element| ui::clean_line(&html::line(*element), 300)).filter(|text| !text.is_empty());
    own.or_else(|| {
        let whole = text("head title")?;
        let first = [" | ", " — ", " – ", " - ", " · ", " » "].into_iter().find_map(|mark| whole.rsplit_once(mark)).map(|(first, _)| first.trim().to_owned());
        Some(first.filter(|first| first.split_whitespace().count() >= 3).unwrap_or(whole))
    })
    .or_else(|| text("h1"))
    .unwrap_or_default()
}

/// The page with only its article left in, and the parts of that.
fn extract(source: &str, filters: &[String], title: &str) -> (Html, Vec<NodeId>, usize) {
    let attempt = |strict: bool| {
        let mut page = html::page(source);
        let invalid = filter(&mut page, filters);
        clean(&mut page, strict);
        let article = best(&page);
        tidy(&mut page, &article, title);
        let size: usize = article.iter().filter_map(|id| page.tree.get(*id)).map(length).sum();
        (page, article, invalid, size)
    };
    let (page, article, invalid, size) = attempt(true);
    if size >= ENOUGH {
        return (page, article, invalid);
    }
    let (other, others, _, more) = attempt(false);
    if more > size { (other, others, invalid) } else { (page, article, invalid) }
}

/// The addresses in a `srcset` with their widths. An address may contain commas.
pub fn srcset(raw: &str) -> Vec<(String, Option<u32>)> {
    let mut found = vec![];
    let mut rest = raw;
    while found.len() < 50 {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (address, after) = rest.split_at(end);
        if let Some(alone) = address.strip_suffix(',') {
            found.push((alone.to_owned(), None));
            rest = after;
            continue;
        }
        let (size, after) = after.split_once(',').unwrap_or((after, ""));
        found.push((address.to_owned(), size.split_whitespace().find_map(|part| part.strip_suffix('w')?.parse().ok()).filter(|width| *width > 0)));
        rest = after;
    }
    found
}

/// The picture that a resizing service was asked for: `…/image?url=<original>`.
pub fn original(address: &Url) -> Option<Url> {
    let inner = address.query_pairs().find(|(name, _)| name == "url")?.1;
    let inner = address.join(&inner).ok()?;
    (inner != *address && matches!(inner.scheme(), "http" | "https")).then_some(inner)
}

fn known_ending(address: &Url) -> bool {
    let path = address.path().to_lowercase();
    [".jpg", ".jpeg", ".png", ".gif"].iter().any(|ending| path.ends_with(ending))
}

/// The best address of a picture element. Pages that load pictures late keep it in odd places.
pub fn picture(element: ElementRef, base: &Url) -> Option<Url> {
    let mut raw: Vec<String> = ["src", "data-src", "data-original", "data-lazy-src", "data-actualsrc"].iter().filter_map(|name| element.attr(name)).map(str::to_owned).collect();
    if let Some(set) = element.attr("srcset").or(element.attr("data-srcset")) {
        raw.extend(srcset(set).into_iter().map(|(address, _)| address));
    }
    let mut found: Vec<Url> = vec![];
    for address in raw.iter().map(|raw| raw.trim()).filter(|raw| !raw.is_empty()).filter_map(|raw| base.join(raw).ok()) {
        let inner = original(&address);
        found.extend([Some(address), inner].into_iter().flatten().filter(|address| matches!(address.scheme(), "http" | "https")));
    }
    let best = found.iter().find(|address| known_ending(address)).or(found.last());
    best.cloned()
}

pub fn read(source: &str, base: &Url, filters: &[String]) -> Result<Article, String> {
    let whole = html::page(source);
    let title = title(&whole);
    let language = whole.root_element().attr("lang").unwrap_or_default().trim().to_owned();
    let language = if (2..=12).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { language } else { "en".into() };
    drop(whole);
    let (page, article, invalid) = extract(source, filters, &title);
    let pictures = |element: ElementRef| picture(element, base).map(String::from);
    let converter = Converter { base: Some(base), pictures: &pictures };
    let parts: Vec<String> = article.iter().filter_map(|id| page.tree.get(*id)).map(|node| converter.page(node)).collect();
    let markdown = parts.join("\n\n").trim().to_owned();
    if markdown.is_empty() {
        return Err("No article was found on this page. Some pages fill themselves only inside a browser.".into());
    }
    let title = if title.is_empty() { base.host_str().unwrap_or("Reading").to_owned() } else { title };
    Ok(Article { title, markdown, language, invalid })
}

// ---------------------------------------------------------------- Suggestions for filters

/// A class or id as it has to stand in CSS.
pub fn css_name(name: &str) -> String {
    let mut out = String::new();
    for (index, c) in name.chars().enumerate() {
        if c.is_ascii_digit() && (index == 0 || (index == 1 && name.starts_with('-'))) {
            out.push_str(&format!("\\{:x} ", u32::from(c)));
        } else if c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() || (c == '-' && name.len() > 1) {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
    out
}

/// The ways to name an element: selector, how exact it is, and its group for the short list.
fn ways(element: &Element) -> Vec<(String, i64, String)> {
    let tag = element.name();
    let mut found = vec![];
    if let Some(id) = element.attr("id").map(str::trim).filter(|id| !id.is_empty() && id.len() <= 100 && !id.contains(char::is_whitespace)) {
        let css = format!("#{}", css_name(id));
        found.push((css.clone(), 45, css));
    }
    for class in element.attr("class").unwrap_or_default().split_whitespace().filter(|class| class.len() <= 100).take(20) {
        let css = css_name(class);
        found.push((format!(".{css}"), 30, format!(".{css}").to_lowercase()));
        found.push((format!("{tag}.{css}"), 35, format!(".{css}").to_lowercase()));
    }
    if ["figure", "aside", "blockquote", "img", "video", "iframe", "canvas", "code", "pre"].contains(&tag) {
        found.push((tag.to_owned(), 5, tag.to_owned()));
    }
    found
}

fn risk(matches: usize) -> i64 {
    match matches {
        1 => 15,
        2..=4 => 8,
        5..=10 => -8,
        11..=20 => -20,
        0 => 0,
        _ => -35,
    }
}

/// Selectors for the parts of the article, the most promising first.
pub fn suggestions(source: &str, base: &Url, filters: &[String]) -> Vec<Value> {
    let whole = html::page(source);
    let mut counts: HashMap<String, usize> = HashMap::new();
    for element in whole.tree.root().descendants().filter_map(|node| node.value().as_element()) {
        for (css, _, _) in ways(element) {
            *counts.entry(css).or_default() += 1;
        }
    }
    let (page, article, _) = extract(source, filters, &title(&whole));
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<(String, i64, String, String, Option<String>)> = vec![];
    for node in article.iter().filter_map(|id| page.tree.get(*id)).flat_map(|node| node.descendants()) {
        let Some(element) = node.value().as_element().filter(|element| !matches!(element.name(), "html" | "body")) else { continue };
        let ways = ways(element);
        if ways.is_empty() {
            continue;
        }
        let text = ui::clean_line(&html::line(node), 600);
        let image = node.descendants().filter_map(ElementRef::wrap).find(|part| part.value().name() == "img").and_then(|part| picture(part, base)).map(String::from);
        for (css, exact, group) in ways {
            if let Some(entry) = known.get(&css).and_then(|index| found.get_mut(*index)) {
                if entry.3.len() < 1200 && !text.is_empty() {
                    entry.3 = format!("{}\n{text}", entry.3);
                }
                entry.4 = entry.4.take().or_else(|| image.clone());
            } else if found.len() < MOST_SELECTORS {
                known.insert(css.clone(), found.len());
                found.push((css, exact, group, text.clone(), image.clone()));
            }
        }
    }
    let general: HashSet<&str> = ["container", "content", "wrapper", "inner", "outer", "main", "body", "layout", "grid", "row", "col", "module", "block"].into();
    let mut rated: Vec<Value> = found.into_iter().map(|(css, exact, group, text, image)| {
        let matches = counts.get(&css).copied().unwrap_or(1);
        let shown = if text.trim().is_empty() && image.is_none() { -8 } else { 8 };
        let broad = if general.contains(group.trim_start_matches('.')) { -10 } else { 0 };
        json!({"css": css, "group": group, "matches": matches, "exact": exact, "risk": risk(matches), "confidence": exact + risk(matches) + shown + broad, "text": text.trim(), "image": image})
    }).collect();
    rated.sort_by_key(|one| (std::cmp::Reverse(one["confidence"].as_i64()), one["matches"].as_u64(), one["css"].as_str().map(str::to_owned)));
    rated
}

/// The short list: one selector of each group, at least 20 of them, and all that are promising.
pub fn recommended(all: &[Value]) -> Vec<&Value> {
    let mut groups = HashSet::new();
    let single: Vec<&Value> = all.iter().filter(|one| groups.insert(one["group"].as_str().unwrap_or_default())).collect();
    let good = single.iter().take_while(|one| one["confidence"].as_i64().unwrap_or_default() >= 28).count();
    single.into_iter().take(good.max(20)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(word: &str) -> String {
        format!("{word} is a sentence, with commas, and enough words to look like the text of an article. ").repeat(4)
    }

    fn page() -> String {
        format!(
            r#"<html lang="ru"><head><title>Мост через реку сегодня | Site</title></head><body>
            <header><div class="menu"><a href="/">Home</a></div></header>
            <div class="layout"><div class="sidebar"><p>{side}</p></div>
              <div class="story"><h1>Мост через реку сегодня</h1><p class="lead">{a}</p>
                <div class="share-box"><a href="/s">Share this with everyone you know</a></div>
                <figure><img data-src="/i/мост.jpg" src="data:image/gif;base64,AAAA" alt="Мост"></figure>
                <p>{b} <a href="/more">more</a></p><ul class="tags"><li><a href="/t/1">One tag</a></li><li><a href="/t/2">Other tag</a></li></ul><ul><li>First point</li><li>Second</li></ul></div>
              <div class="comments"><p>{c}</p></div></div>
            <footer><p>{d}</p></footer><script>var x = "{e}"</script></body></html>"#,
            side = long("Side"), a = long("Alpha"), b = long("Beta"), c = long("Comment"), d = long("Footer"), e = long("Script")
        )
    }

    fn base() -> Url {
        Url::parse("https://a.example/news/1.html").unwrap()
    }

    #[test]
    fn the_article_is_found() {
        let article = read(&page(), &base(), &[]).unwrap();
        assert_eq!((article.title.as_str(), article.language.as_str()), ("Мост через реку сегодня", "ru"));
        let text = article.markdown;
        for good in ["Alpha is", "Beta is", "[more](https://a.example/more)", "![Мост](https://a.example/i/%D0%BC%D0%BE%D1%81%D1%82.jpg)", "- First point"] {
            assert!(text.contains(good), "{good} in {text}");
        }
        for bad in ["Home", "Side is", "Share this", "Comment is", "Footer is", "Script is", "One tag", "# Мост"] {
            assert!(!text.contains(bad), "{bad} in {text}");
        }
    }

    #[test]
    fn filters_remove_parts_and_may_be_wrong() {
        let article = read(&page(), &base(), &[".lead".into(), "p:::".into()]).unwrap();
        assert!(!article.markdown.contains("Alpha") && article.markdown.contains("Beta") && article.invalid == 1);
        assert!(read("<html></html>", &base(), &[]).is_err() && read("", &base(), &[]).is_err());
        assert!(read("<p>Short but whole.</p>", &base(), &[]).unwrap().markdown.contains("Short but whole"));
        assert!(read(&format!("{}<p>{}</p>", "<div>".repeat(2_000), long("Deep")), &base(), &[]).unwrap().markdown.contains("Deep is"));
    }

    #[test]
    fn picture_addresses() {
        assert_eq!(srcset("a,b.jpg 100w, https://x.example/w_3,h_4/c.jpg 2x,d.jpg"), [("a,b.jpg".into(), Some(100)), ("https://x.example/w_3,h_4/c.jpg".into(), None), ("d.jpg".into(), None)]);
        let find = |html: &str| {
            let page = html::page(html);
            picture(html::first(page.root_element(), "img").unwrap(), &base()).map(String::from)
        };
        assert_eq!(find("<img src='/_next/image?url=%2Fa.png&w=640'>").as_deref(), Some("https://a.example/a.png"));
        assert_eq!(find("<img src='/x.webp' srcset='/y.webp 1x, /z.jpg 2x'>").as_deref(), Some("https://a.example/z.jpg"));
        assert_eq!(find("<img src='/x.webp'>").as_deref(), Some("https://a.example/x.webp"));
        assert_eq!((find("<img src='data:image/png;base64,AA'>"), find("<img>")), (None, None));
    }

    #[test]
    fn selectors_are_suggested_and_work() {
        let all = suggestions(&page(), &base(), &[]);
        let lead = all.iter().find(|one| one["css"] == "p.lead").unwrap();
        assert_eq!((&lead["matches"], &lead["confidence"]), (&json!(1), &json!(58)));
        assert!(lead["text"].as_str().unwrap().starts_with("Alpha is"));
        let short = recommended(&all);
        assert_eq!(short.iter().filter(|one| one["group"] == ".lead").count(), 1);
        for name in ["2col", "md:w-1/2", "-3x", "класс", "a,b", "-"] {
            let html = format!("<p class=\"{name}\">x</p>");
            let css = html::selector(&format!(".{}", css_name(name))).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(html::page(&html).select(&css).count(), 1, "{name}");
        }
    }
}
