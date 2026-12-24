//! Finds the article in a web page: what it is called, who wrote it, and which part of the
//! document holds the text.
use super::markdown;
use ego_tree::{iter::Edge, NodeId};
use scraper::{ElementRef, Html, Node, Selector};
use serde_json::Value;
use std::collections::HashMap;
use tezbar_port_kit::ui;
use url::Url;

#[derive(Debug, Default)]
pub struct Article {
    pub title: String,
    pub author: String,
    pub markdown: String,
    pub words: usize,
    /// Address and the exact text that shows it, so that a missing picture can be taken out.
    pub images: Vec<(String, String)>,
}

/// Characters of text below every element: all of them, and those inside links.
pub type Sizes = HashMap<NodeId, (usize, usize)>;

/// Elements that never hold readable text.
const SILENT: [&str; 23] = [
    "script", "style", "noscript", "template", "object", "embed", "svg", "canvas", "button", "input", "select", "textarea",
    "nav", "dialog", "link", "meta", "head", "footer", "map", "progress", "datalist", "title", "menu",
];
const SILENT_ROLES: [&str; 13] = [
    "navigation", "banner", "contentinfo", "complementary", "search", "dialog", "alertdialog", "menu", "menubar", "toolbar",
    "tablist", "tooltip", "button",
];
/// Words in class names and ids that mark the parts around an article.
const AROUND: [&str; 36] = [
    "ad", "ads", "advert", "advertisement", "banner", "breadcrumb", "breadcrumbs", "comments", "comment", "cookie", "cookies",
    "disqus", "footer", "masthead", "menu", "modal", "nav", "navbar", "navigation", "newsletter", "outbrain", "paywall", "popup",
    "promo", "recommended", "related", "share", "sharing", "sidebar", "signup", "skip", "social", "sponsored", "subscribe", "taboola",
    "toc",
];

fn all<'a>(page: &'a Html, selector: &str) -> Vec<ElementRef<'a>> {
    Selector::parse(selector).map(|s| page.select(&s).collect()).unwrap_or_default()
}

fn line(text: &str) -> String {
    ui::clean_line(text, 600)
}

pub fn text_of(element: ElementRef) -> String {
    element.text().collect()
}

fn meta(page: &Html, names: &[&str]) -> String {
    for name in names {
        for tag in all(page, "meta[content]") {
            let own = tag.attr("property").or_else(|| tag.attr("name")).or_else(|| tag.attr("itemprop"));
            if own.is_some_and(|own| own.eq_ignore_ascii_case(name)) {
                let content = line(tag.attr("content").unwrap_or_default());
                if !content.is_empty() {
                    return content;
                }
            }
        }
    }
    String::new()
}

/// `author.name` of the article described in the page's structured data.
fn described_author(page: &Html) -> Option<String> {
    let names = |author: &Value| -> Vec<String> {
        let people = author.as_array().cloned().unwrap_or_else(|| vec![author.clone()]);
        people.iter().filter_map(|p| p["name"].as_str().or_else(|| p.as_str())).map(line).filter(|n| !n.is_empty()).collect()
    };
    for script in all(page, "script[type='application/ld+json']") {
        let Ok(data) = serde_json::from_str::<Value>(&text_of(script)) else { continue };
        let entries = data.as_array().or_else(|| data["@graph"].as_array()).cloned().unwrap_or_else(|| vec![data.clone()]);
        let found = entries.iter().map(|entry| names(&entry["author"])).find(|names| !names.is_empty());
        if let Some(found) = found {
            return Some(found.join(", "));
        }
    }
    None
}

fn author(page: &Html) -> String {
    let named = meta(page, &["author", "article:author", "dc.creator", "twitter:creator"]);
    if !named.is_empty() && !named.starts_with("http") {
        return named;
    }
    if let Some(described) = described_author(page) {
        return described;
    }
    let shown = all(page, "[rel~='author'], [itemprop='author'], .byline, .author-name").into_iter();
    shown.map(|e| line(&text_of(e))).find(|t| !t.is_empty() && t.chars().count() < 100).unwrap_or_default()
}

/// The title without the name of the website around it.
fn title(page: &Html, host: &str) -> String {
    let heading = all(page, "h1").first().map(|e| line(&text_of(*e))).unwrap_or_default();
    let mut title = meta(page, &["og:title", "twitter:title"]);
    if title.is_empty() {
        title = all(page, "head title").first().map(|e| line(&text_of(*e))).unwrap_or_default();
    }
    if title.is_empty() {
        return if heading.is_empty() { host.to_owned() } else { heading };
    }
    let site = meta(page, &["og:site_name", "application-name"]).to_lowercase();
    for separator in [" | ", " - ", " \u{2013} ", " \u{2014} ", " \u{b7} ", " :: "] {
        if let Some((rest, last)) = title.rsplit_once(separator) {
            let last = last.to_lowercase();
            if !rest.trim().is_empty() && (last == site || rest.trim() == heading) {
                return rest.trim().to_owned();
            }
        }
    }
    title
}

fn base(page: &Html, url: &Url) -> Url {
    let own = all(page, "base[href]").first().and_then(|b| url.join(b.attr("href")?).ok());
    own.filter(|u| matches!(u.scheme(), "http" | "https")).unwrap_or_else(|| url.clone())
}

fn sizes(page: &Html) -> Sizes {
    let mut sizes = Sizes::new();
    // Open elements with their counts so far. A silent element counts as empty.
    let mut open: Vec<(usize, usize)> = vec![(0, 0)];
    let mut silent = 0usize;
    let mut links = 0usize;
    for edge in page.tree.root().traverse() {
        match edge {
            Edge::Open(node) => match node.value() {
                Node::Element(element) => {
                    silent += usize::from(SILENT.contains(&element.name()));
                    links += usize::from(element.name() == "a");
                    open.push((0, 0));
                }
                Node::Text(text) if silent == 0 => {
                    let count = text.split_whitespace().map(|w| w.chars().count() + 1).sum::<usize>();
                    if let Some(last) = open.last_mut() {
                        last.0 += count;
                        last.1 += if links > 0 { count } else { 0 };
                    }
                }
                _ => {}
            },
            Edge::Close(node) => {
                if let Node::Element(element) = node.value() {
                    silent -= usize::from(SILENT.contains(&element.name()));
                    links -= usize::from(element.name() == "a");
                    let own = open.pop().unwrap_or_default();
                    sizes.insert(node.id(), own);
                    if let Some(last) = open.last_mut() {
                        last.0 += own.0;
                        last.1 += own.1;
                    }
                }
            }
        }
    }
    sizes
}

fn own_text(sizes: &Sizes, element: &ElementRef) -> usize {
    sizes.get(&element.id()).map_or(0, |(all, links)| all.saturating_sub(*links))
}

fn hidden(element: &ElementRef) -> bool {
    let style = element.attr("style").unwrap_or_default().to_ascii_lowercase().replace(' ', "");
    element.attr("hidden").is_some_and(|v| !v.eq_ignore_ascii_case("until-found"))
        || element.attr("aria-hidden") == Some("true")
        || style.contains("display:none")
        || style.contains("visibility:hidden")
        || element.value().classes().any(|c| matches!(c, "sr-only" | "visually-hidden" | "screen-reader-text"))
}

/// Menus, adverts, comments and the like. `whole` is the size of the part being read: something
/// that holds most of it is the article, whatever it is called.
pub fn clutter(element: &ElementRef, sizes: &Sizes, whole: usize) -> bool {
    let name = element.value().name();
    if SILENT.contains(&name) || hidden(element) {
        return true;
    }
    if element.attr("role").is_some_and(|role| SILENT_ROLES.contains(&role)) {
        return true;
    }
    if matches!(name, "html" | "body" | "main" | "article" | "p" | "pre" | "code" | "table" | "tr" | "td" | "h1" | "h2" | "h3") {
        return false;
    }
    let (size, links) = sizes.get(&element.id()).copied().unwrap_or_default();
    if size * 2 > whole {
        return false;
    }
    if name == "form" || (name == "header" && links * 2 > size) {
        return true;
    }
    let marks = || element.value().classes().chain(element.value().id());
    if name == "aside" {
        let note = ["note", "tip", "warning", "caution", "danger", "info", "callout", "admonition", "important"];
        return !marks().any(|mark| parts(mark).any(|part| note.contains(&part.as_str())));
    }
    marks().any(|mark| {
        let parts: Vec<String> = parts(mark).collect();
        let around = |part: Option<&String>| part.is_some_and(|p| AROUND.contains(&p.as_str()));
        around(parts.first()) || around(parts.last())
    })
}

fn parts(mark: &str) -> impl Iterator<Item = String> + '_ {
    mark.split(['-', '_', ':']).filter(|p| !p.is_empty()).map(str::to_ascii_lowercase)
}

/// The part of the page to read.
fn root<'a>(page: &'a Html, sizes: &Sizes) -> ElementRef<'a> {
    let body = all(page, "body").first().copied().unwrap_or_else(|| page.root_element());
    let enough = (own_text(sizes, &body) / 4).max(140);
    let main = all(page, "main, [role='main']").into_iter().max_by_key(|e| own_text(sizes, e));
    let within = main.map_or(0, |e| own_text(sizes, &e));
    let selector = "article, [role='article'], [itemprop='articleBody'], .post-content, .article-body, .entry-content, .markdown-body";
    let articles = all(page, selector);
    // The first of equals: the outer one, which also holds the pictures around the text.
    let best = articles.iter().rev().max_by_key(|e| own_text(sizes, e)).copied();
    if let Some(best) = best.filter(|e| own_text(sizes, e) >= enough.max(within / 2)) {
        return best;
    }
    if let Some(main) = main.filter(|_| within >= enough) {
        return main;
    }
    // Nothing is marked up: go down while one child holds nearly everything.
    let mut at = body;
    loop {
        let goal = own_text(sizes, &at) * 8 / 10;
        let next = at.children().filter_map(ElementRef::wrap).find(|child| {
            matches!(child.value().name(), "div" | "section" | "main" | "article" | "center" | "table" | "tbody" | "tr" | "td")
                && goal > 0
                && own_text(sizes, child) > goal
        });
        match next {
            Some(next) => at = next,
            None => return at,
        }
    }
}

/// Whether elements are nested thousands of levels deep. No real page does that, and it makes
/// parsing take minutes.
fn bottomless(html: &str) -> bool {
    const NESTING: [&str; 12] = ["div", "span", "section", "ul", "ol", "li", "table", "blockquote", "font", "b", "i", "a"];
    let mut depth = 0i32;
    html.split('<').skip(1).any(|tag| {
        let (step, tag) = tag.strip_prefix('/').map_or((1, tag), |tag| (-1, tag));
        let end = tag.bytes().take_while(u8::is_ascii_alphanumeric).count().min(12);
        if NESTING.iter().any(|name| name.eq_ignore_ascii_case(&tag[..end])) {
            depth = (depth + step).max(0);
        }
        depth > 3000
    })
}

pub fn read(html: &str, url: &Url) -> Result<Article, String> {
    if bottomless(html) {
        return Err("The page is nested too deeply to be read".into());
    }
    let page = Html::parse_document(html);
    let sizes = sizes(&page);
    let root = root(&page, &sizes);
    let title = title(&page, url.host_str().unwrap_or_default());
    let whole = sizes.get(&root.id()).map_or(0, |(all, _)| *all);
    let mut writer = markdown::Writer::new(base(&page, url), &sizes, whole, &title);
    let markdown = writer.write(root);
    let images = std::mem::take(&mut writer.images);
    let words = root_words(&markdown);
    if words == 0 && images.is_empty() {
        return Err("No readable text was found. The page may only work with JavaScript.".into());
    }
    Ok(Article { title, author: author(&page), markdown, words, images })
}

/// Words of the text, without marks such as `#` and without link addresses.
fn root_words(markdown: &str) -> usize {
    markdown
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric) && !w.contains("](http"))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> Url {
        Url::parse("https://example.com/blog/post").unwrap()
    }

    const LONG: &str = "Комета прошла мимо Земли этой ночью, и её было видно без телескопа почти в каждом городе, где погода позволила. \
        Астрономы обещают, что она вернётся не раньше, чем через шесть тысяч лет. 🙂";

    #[test]
    fn the_article_is_found_without_what_surrounds_it() {
        let html = format!(
            "<html><head><title>Комета | Новости</title><meta property='og:site_name' content='Новости'>\
             <script type='application/ld+json'>{{\"@type\":\"Article\",\"author\":[{{\"name\":\"Ада Л.\"}}]}}</script></head><body>\
             <nav><a href='/'>Главная</a></nav><div class='sidebar'>Реклама</div>\
             <main><article><h1>Комета</h1><p>{LONG}</p><div class='social-share'>Поделиться</div><p>{LONG}</p></article>\
             <section class='comments'><p>Первый!</p></section></main><footer>© 2026</footer></body></html>"
        );
        let article = read(&html, &at()).unwrap();
        assert_eq!((article.title.as_str(), article.author.as_str()), ("Комета", "Ада Л."));
        assert_eq!(article.markdown, format!("{LONG}\n\n{LONG}"));
        assert!(article.words > 50);
    }

    #[test]
    fn pages_without_marks_are_read_too() {
        let html = format!("<body><div id=menu><a href=/a>a</a></div><div class='has-sidebar'><div>{LONG}<p>{LONG}</div></div>");
        let article = read(&html, &at()).unwrap();
        assert!(article.markdown.contains("шесть тысяч лет") && !article.markdown.contains("[a]"), "{}", article.markdown);
        assert_eq!(article.title, "example.com");
    }

    #[test]
    fn a_page_without_text_is_an_error() {
        for html in ["", "<div id=root></div><script>x()</script>", "<body><p hidden>x</p><noscript>Enable it</noscript></body>"] {
            assert!(read(html, &at()).is_err(), "{html}");
        }
    }

    #[test]
    fn endless_nesting_does_not_crash() {
        let read = |levels: usize| {
            let html = format!("{}deep text{}", "<div>".repeat(levels), "</div>".repeat(levels));
            let thread = std::thread::Builder::new().stack_size(32 * 1024 * 1024);
            thread.spawn(move || read(&html, &at()).map(|a| a.markdown)).unwrap().join().unwrap()
        };
        assert_eq!(read(1500).unwrap(), "deep text");
        assert!(read(50_000).is_err());
    }
}
