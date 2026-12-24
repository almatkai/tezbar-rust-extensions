//! Reads the side menu of a documentation website.
use crate::html::{self, Tag, Token};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};
use url::Url;

/// The links that `wanted` accepts, each with the closest heading above it as its section.
/// Elements accepted by `heading` must not contain another element of the same name.
pub fn links(page: &str, base: &str, heading: impl Fn(&Tag) -> bool, wanted: impl Fn(&Tag) -> bool) -> Vec<Value> {
    let Ok(base) = Url::parse(base) else { return vec![] };
    let mut found: Vec<Value> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut section = String::new();
    let mut stream = html::tokens(page);
    while let Some(token) = stream.next() {
        let Token::Open(tag) = token else { continue };
        let is_heading = heading(&tag);
        if !is_heading && (tag.name != "a" || !wanted(&tag)) {
            continue;
        }
        let end = html::close_of(page, stream.at, &tag.name);
        let label = ui::clean_line(&html::text(&page[stream.at..end]), 300);
        stream.at = end;
        if is_heading {
            section = label;
            continue;
        }
        let url = tag.attr("href").and_then(|href| base.join(&href).ok()).and_then(|url| web::safe_link(url.as_str()));
        if let Some(url) = url.filter(|url| !label.is_empty() && seen.insert(url.clone())) {
            found.push(json!({"title": label, "url": url, "section": section}));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_get_the_heading_above_them() {
        let page = "<a href=/x>Skip</a><h3>One &amp; two</h3><li><a class=k href='/a/'><p>First<svg><title>i</title></svg></p></a>\
            <a class=k href=/a/>Again</a><a class=k href=javascript:x>No</a><a class=k href=/e></a><h3>Three</h3><a class=k href=b>\u{44f}</a>";
        let found = links(page, "https://s.example/d/", |t| t.name == "h3", |t| t.has_class("k"));
        let short: Vec<_> = found.iter().map(|e| (ui::text(e, "section"), ui::text(e, "title"), ui::text(e, "url"))).collect();
        assert_eq!(short, [("One & two", "First", "https://s.example/a/"), ("Three", "\u{44f}", "https://s.example/d/b")]);
        assert!(links("<h3><a class=k href=", "https://s.example", |t| t.name == "h3", |_| true).is_empty());
    }
}