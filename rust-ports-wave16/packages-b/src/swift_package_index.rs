//! Swift Package Index: the site's search page read as a list, as the original does.
use crate::kit::{self, Found, Spec};
use scraper::{ElementRef, Html, Selector};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://swiftpackageindex.com";
const SPEC: Spec = Spec {
    title: "Search Swift Packages",
    placeholder: "Search Swift packages",
    hint: "Type a package name, an author or a keyword",
};

fn text(element: ElementRef, selector: &str) -> String {
    let found = Selector::parse(selector).ok().and_then(|s| element.select(&s).next());
    found.map(|e| ui::clean_line(&e.text().collect::<Vec<_>>().join(" "), 600)).unwrap_or_default()
}

/// The owner and repository of a link such as `/Alamofire/Alamofire`.
fn package_path(href: &str) -> Option<(&str, &str)> {
    let path = href.strip_prefix(SITE).unwrap_or(href);
    let (owner, name) = path.strip_prefix('/')?.trim_end_matches('/').split_once('/')?;
    let fits = |part: &str| {
        !matches!(part, "" | "." | "..") && part.len() <= 120 && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    (fits(owner) && fits(name)).then_some((owner, name))
}

fn read(page: &str) -> Result<Found, String> {
    let page = Html::parse_document(page);
    let all = |selector: &str| Selector::parse(selector).map(|s| page.select(&s).collect::<Vec<_>>()).unwrap_or_default();
    if all(".package-results #package-list").is_empty() {
        return Err("The search page of the Swift Package Index has changed".into());
    }
    let rows = all(".package-results #package-list > li > a[href]")
        .into_iter()
        .filter_map(|link| {
            let (owner, name) = package_path(link.value().attr("href")?)?;
            Some(json!({
                "id": format!("{owner}/{name}"), "owner": owner, "repository": name,
                "title": text(link, "h4"), "about": text(link, "p"),
                "stars": text(link, ".metadata .stars"), "activity": text(link, ".metadata .activity"),
            }))
        })
        .collect();
    Ok(Found { rows, more: !all(".package-results .next a").is_empty() })
}

async fn fetch(query: &str, page: u64) -> Result<Found, String> {
    if query.is_empty() {
        return Ok(Found { rows: vec![], more: false });
    }
    let url = kit::address(&format!("{SITE}/search"), &[("query", query), ("page", &page.to_string())]);
    let reply = web::Request::get(url).timeout(20).send().await?.success()?;
    read(&reply.text())
}

async fn search(state: &mut Value) {
    let found = fetch(ui::text(state, "query"), 1).await;
    kit::keep(state, found);
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|package| {
            let (id, owner, repository) = (ui::text(package, "id"), ui::text(package, "owner"), ui::text(package, "repository"));
            let title = Some(ui::text(package, "title")).filter(|t| !t.is_empty()).unwrap_or(repository);
            let actions = vec![
                view.action("Open Swift Package Index Page", "open", format!("{SITE}/{id}")),
                view.action("Open Author on Swift Package Index", "open", format!("{SITE}/{owner}")),
                view.action("Open GitHub Repository", "open", format!("https://github.com/{id}")),
                view.action("Open Author on GitHub", "open", format!("https://github.com/{owner}")),
                view.action("Copy Package URL", "copy", format!("https://github.com/{id}.git")),
            ];
            let notes = [ui::text(package, "stars"), ui::text(package, "activity"), &format!("@{owner}")];
            kit::row(id, "raycast-Box", title, ui::text(package, "about"), &notes, actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    kit::results(view, state, &SPEC, sections, json!({}))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE => {
            let next = kit::next_page(state);
            let found = fetch(ui::text(state, "query"), next).await?;
            kit::append(state, found, "id");
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            if verb == "refresh" {
                search(state).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_package_links_become_rows() {
        assert_eq!(package_path("/Alamofire/Alamofire"), Some(("Alamofire", "Alamofire")));
        assert_eq!(package_path("https://swiftpackageindex.com/a/b.swift/"), Some(("a", "b.swift")));
        for bad in ["", "/", "/a", "/a/b/c", "//evil.org/x", "https://evil.org/a/b", "/a/..", "/a/b?x=1", "javascript:1", "/\u{0434}/x"] {
            assert_eq!(package_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_search_page_is_read() {
        let page = r##"<section class="package-results"><ul id="package-list">
            <li><a href="/a/b"><h4>B &amp; C</h4><p>Fast
            things</p><ul class="metadata"><li class="stars"><small>42 stars</small></li></ul></a></li>
            <li><a href="https://evil.org/a/b"><h4>No</h4></a></li><li><a href="/c/d"></a></li></ul>
            <ul class="pagination"><li class="next"><a href="/search?page=2">Next</a></li></ul></section>"##;
        let found = read(page).unwrap();
        assert_eq!(found.rows.len(), 2);
        assert_eq!(found.rows[0]["title"], "B & C");
        assert_eq!((ui::text(&found.rows[0], "about"), ui::text(&found.rows[0], "stars")), ("Fast things", "42 stars"));
        assert!(found.more);
        assert!(!read(r#"<section class="package-results"><ul id="package-list"></ul></section>"#).unwrap().more);
        assert!(read("<html>Maintenance</html>").is_err());
    }
}
