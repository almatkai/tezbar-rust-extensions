//! Searches GitLab's handbook, documentation, design system and icons.
use crate::{
    html,
    kit::{self, text, After, App, Fault, Row, View},
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use std::future::Future;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

/// What the public search of the handbook uses; both are printed in its page source.
const HANDBOOK: &str = "https://3IIMMA8IDY-dsn.algolia.net/1/indexes/handbook-gitlab/query";
const HANDBOOK_APP: &str = "3IIMMA8IDY";
const HANDBOOK_KEY: &str = "71feb3efa6044f78ab6b8a7422e727b7";
const DOCS: &str = "https://docs.gitlab.com";
const DESIGN: &str = "https://design.gitlab.com";
const NAVIGATION: &str = "https://gitlab.com/gitlab-org/gitlab-services/design.gitlab.com/-/raw/main/nav.json";
const SPRITE: &str = "https://unpkg.com/@gitlab/svgs/dist/icons.svg";
const DAY: i64 = 86_400;

struct GitLab;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&GitLab, ctx, command, op, payload, state).await
}

// ---------------------------------------------------------------- handbook

async fn search_handbook(query: &str) -> Result<Vec<Value>, Fault> {
    let body = json!({
        "query": query, "hitsPerPage": 50, "attributesToRetrieve": ["url", "hierarchy", "content", "type"],
        "attributesToSnippet": ["content:30"], "snippetEllipsisText": "…",
    });
    let request = Request::post(HANDBOOK, body).header("X-Algolia-Application-Id", HANDBOOK_APP).header("X-Algolia-API-Key", HANDBOOK_KEY);
    let answer = kit::judge(&request.send().await?, "The handbook search")?;
    let hits = answer["hits"].as_array().ok_or_else(|| unknown("The handbook search"))?;
    Ok(hits.iter().map(handbook_hit).collect())
}

fn unknown(service: &str) -> Fault {
    Fault::titled("Unknown Answer", format!("{service} answered in a format this extension does not know."))
}

fn handbook_hit(hit: &Value) -> Value {
    let level = |n: usize| hit["hierarchy"][format!("lvl{n}")].as_str().filter(|name| !name.is_empty());
    let url = text(hit, "url");
    let snippet = hit["_snippetResult"]["content"]["value"].as_str().unwrap_or_default();
    json!({
        "title": html::plain((1..=6).rev().find_map(level).or(level(0)).unwrap_or(url)),
        "about": if snippet.is_empty() { ui::clean_line(text(hit, "content"), 240) } else { html::plain(snippet) },
        "category": html::plain(level(0).unwrap_or_default()), "url": url,
    })
}

// ---------------------------------------------------------------- documentation

/// The value of `name="…"` in a script.
fn constant<'a>(page: &'a str, name: &str) -> Option<&'a str> {
    let after = page.split_once(name)?.1.trim_start().strip_prefix('=')?.trim_start().strip_prefix('"')?;
    after.split_once('"').map(|(value, _)| value).filter(|value| !value.is_empty())
}

/// The address and the public key that the search page itself uses. They change from time to time.
fn search_service(page: &str) -> Option<Value> {
    let (cloud, key, index) = (constant(page, "ELASTIC_CLOUD_ID")?, constant(page, "ELASTIC_KEY")?, constant(page, "ELASTIC_INDEX")?);
    let encoded = cloud.split_once(':')?.1.replace("%3D", "=");
    let decoded = String::from_utf8(STANDARD_NO_PAD.decode(encoded.trim_end_matches('=')).ok()?).ok()?;
    let mut parts = decoded.split('$');
    let (domain, id) = (parts.next()?, parts.next()?);
    let plain = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    let safe = [domain, id, index].into_iter().all(plain) && key.bytes().all(|b| b.is_ascii_graphic());
    safe.then(|| json!({"url": format!("https://{id}.{domain}/{index}/_search"), "key": key}))
}

async fn find_service() -> Result<Value, Fault> {
    let reply = Request::get(format!("{DOCS}/search/")).follow().limit(4 << 20).send().await?;
    if !reply.ok() {
        kit::judge(&reply, "The documentation of GitLab")?;
    }
    search_service(&reply.text()).ok_or_else(|| unknown("The search page of the documentation"))
}

fn docs_query(query: &str) -> Value {
    let fields = json!(["title^3", "page_title^2", "content"]);
    let kind = |kind: &str| json!({"multi_match": {"query": query, "fields": fields, "type": kind}});
    let clause = if query.is_empty() {
        json!({"match_all": {}})
    } else {
        let close = json!({"multi_match": {"query": query, "fields": fields, "type": "best_fields", "operator": "and", "fuzziness": "AUTO"}});
        json!({"bool": {"minimum_should_match": 1, "should": [close, kind("cross_fields"), kind("phrase"), kind("phrase_prefix")]}})
    };
    json!({
        "from": 0, "size": 99, "query": clause, "highlight": {"fields": {"content": {}}},
        "_source": {"includes": ["title", "page_title", "url_path", "gitlab_docs_breadcrumbs", "content"]},
    })
}

async fn search_docs(query: &str, screen: &mut Value) -> Result<Vec<Value>, Fault> {
    let known = screen["service"].is_object();
    let mut service = if known { screen["service"].clone() } else { find_service().await? };
    let ask = |service: &Value| {
        let key = format!("ApiKey {}", text(service, "key"));
        Request::post(text(service, "url"), docs_query(query)).header("Authorization", key).limit(16 << 20).send()
    };
    let mut reply = ask(&service).await?;
    if known && matches!(reply.status, 401 | 403 | 404) {
        service = find_service().await?;
        reply = ask(&service).await?;
    }
    let answer = kit::judge(&reply, "The search of the documentation")?;
    let hits = answer["hits"]["hits"].as_array().ok_or_else(|| unknown("The search of the documentation"))?;
    let rows = hits.iter().map(docs_hit).collect();
    screen["service"] = service;
    Ok(rows)
}

fn docs_hit(hit: &Value) -> Value {
    let page = &hit["_source"];
    let (title, path) = (text(page, "title"), text(page, "url_path"));
    let snippet = hit["highlight"]["content"][0].as_str().unwrap_or_default();
    json!({
        "title": ui::clean_line(if title.is_empty() { text(page, "page_title") } else { title }, 300),
        "about": if snippet.is_empty() { ui::clean_line(text(page, "content"), 240) } else { html::plain(snippet) },
        "category": ui::clean_line(text(page, "gitlab_docs_breadcrumbs"), 200),
        "url": if path.starts_with("http") { path.to_owned() } else { format!("{DOCS}{path}") },
    })
}

// ---------------------------------------------------------------- design system

/// The pages in the navigation of the design system: section, group and page.
fn design_pages(navigation: &Value) -> Vec<Value> {
    let mut pages = vec![];
    for section in kit::array(navigation) {
        for entry in kit::array(&section["items"]) {
            let part = |value: &Value| text(value, "path").trim_matches('/').to_owned();
            let (section, group, above) = (kit::show(&section["title"]), kit::show(&entry["title"]), part(entry));
            if entry["items"].is_array() {
                let mut waiting: Vec<(&Value, usize)> = kit::array(&entry["items"]).iter().rev().map(|leaf| (leaf, 0)).collect();
                while let Some((leaf, depth)) = waiting.pop() {
                    if leaf["items"].is_array() && depth < 4 {
                        waiting.extend(kit::array(&leaf["items"]).iter().rev().map(|leaf| (leaf, depth + 1)));
                    } else {
                        let path = [above.as_str(), &part(leaf)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/");
                        pages.extend(design_page(&path, leaf, format!("{section} / {group}")));
                    }
                }
            } else {
                pages.extend(design_page(&above, entry, section));
            }
        }
    }
    pages
}

fn design_page(path: &str, leaf: &Value, category: String) -> Option<Value> {
    let title = kit::show(&leaf["title"]);
    // Some entries lead to other sites.
    let inside = !text(leaf, "path").contains("://") && !title.is_empty() && !path.is_empty();
    inside.then(|| json!({"title": title, "about": path.replace('/', " / "), "category": category, "url": format!("{DESIGN}/{path}")}))
}

async fn fetch_design() -> Result<Value, Fault> {
    let answer = kit::judge(&Request::get(NAVIGATION).follow().limit(4 << 20).send().await?, "GitLab")?;
    let pages = design_pages(&answer);
    if pages.is_empty() { Err(unknown("The design system")) } else { Ok(json!(pages)) }
}

// ---------------------------------------------------------------- icons

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_once(&format!(" {name}=\""))?.1.split_once('"').map(|(value, _)| value)
}

fn icons(sprite: &str) -> Vec<Value> {
    let mut found: Vec<Value> = sprite
        .split("<symbol")
        .skip(1)
        .filter_map(|part| {
            let (head, rest) = part.split_once('>')?;
            let (inner, _) = rest.split_once("</symbol>")?;
            let name = attribute(head, "id").filter(|name| !name.is_empty())?;
            let shape = attribute(head, "viewBox").filter(|shape| shape.bytes().all(|b| b.is_ascii_digit() || matches!(b, b' ' | b'.' | b'-' | b',')));
            Some(json!({"name": name, "shape": shape.unwrap_or("0 0 16 16"), "inner": inner}))
        })
        .collect();
    found.sort_by(|a, b| text(a, "name").cmp(text(b, "name")));
    found
}

fn svg(icon: &Value, fill: &str) -> String {
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{}\"{fill}>{}</svg>", text(icon, "shape"), text(icon, "inner"))
}

/// The name as it is, with spaces, and in one word.
fn icon_words(icon: &Value) -> String {
    let name = text(icon, "name");
    format!("{name} {} {}", name.replace(['-', '_'], " "), name.replace(['-', '_'], ""))
}

async fn fetch_icons() -> Result<Value, Fault> {
    let reply = Request::get(SPRITE).follow().limit(8 << 20).send().await?;
    if !reply.ok() {
        kit::judge(&reply, "The icon package of GitLab")?;
    }
    let icons = icons(&reply.text());
    if icons.is_empty() { Err(unknown("The icon package of GitLab")) } else { Ok(json!(icons)) }
}

fn icon_tile(icon: &Value, view: &mut View) -> Value {
    let name = text(icon, "name");
    let image = |fill: &str| format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg(icon, &format!(" fill=\"{fill}\""))));
    let actions = vec![
        kit::copy(view, "Copy Icon Name", name, "Icon Name Copied"),
        kit::copy(view, "Copy SVG Markup", &svg(icon, ""), "SVG Copied"),
        view.action("Open Preview", "open", format!("{DESIGN}/svgs/?q={}", sdk::encode_component(name))),
    ];
    let content = json!({"value": {"source": {"light": image("#1f2328"), "dark": image("#f0f3f6")}}, "tooltip": name});
    ui::node("Grid.Item", json!({"id": name, "title": name, "content": content, "actionIds": actions}), vec![])
}

// ---------------------------------------------------------------- common

/// Something that changes rarely: kept for `keep` seconds, and longer while it cannot be fetched.
async fn stored(ctx: &ExtensionContext, name: &str, keep: i64, fetch: impl Future<Output = Result<Value, Fault>>) -> Result<Value, Fault> {
    let store = sdk::read_store(ctx, name).await?;
    let now = Utc::now().timestamp();
    let have = store["rows"].as_array().is_some_and(|rows| !rows.is_empty());
    let fresh = store["at"].as_i64().is_some_and(|at| (0..keep).contains(&now.saturating_sub(at)));
    if have && fresh {
        return Ok(store["rows"].clone());
    }
    let rows = match fetch.await {
        Ok(rows) => rows,
        Err(_) if have => return Ok(store["rows"].clone()),
        Err(fault) => return Err(fault),
    };
    let kept = json!({"at": now, "rows": rows});
    sdk::update_store(ctx, name, move |store| {
        *store = kept;
        Ok(())
    })
    .await?;
    Ok(rows)
}

/// Whether a page belongs to GitLab, so its text may be fetched and shown here.
fn is_gitlab(address: &str) -> bool {
    let url = url::Url::parse(address).ok().filter(|url| url.scheme() == "https");
    url.is_some_and(|url| url.host_str().is_some_and(|host| host == "gitlab.com" || host.ends_with(".gitlab.com")))
}

async fn page_text(address: &str) -> Result<String, Fault> {
    if !is_gitlab(address) {
        return Ok(String::new());
    }
    let browser = |fault: Fault| fault.link("Open in Browser", address);
    let reply = Request::get(address).header("Accept", "text/html").follow().limit(8 << 20).timeout(20).send().await;
    let reply = reply.map_err(|error| browser(error.into()))?;
    if !reply.ok() {
        kit::judge(&reply, "GitLab").map_err(browser)?;
    }
    let (page, address) = (reply.text(), address.to_owned());
    let convert = move || html::markdown(html::main_part(&page), &address, &["nav", "aside", "footer", "h1", "button"]);
    tokio::task::spawn_blocking(convert).await.map_err(|_| "This page could not be read".into())
}

fn page_row(index: usize, page: &Value, view: &mut View) -> Value {
    let (title, url, category) = (text(page, "title"), text(page, "url"), text(page, "category"));
    let actions = vec![
        view.action("Show Details", "push", json!({"kind": "page", "title": title, "category": category, "url": url})),
        view.action("Open in Browser", "open", url),
        kit::copy(view, "Copy URL", url, "URL Copied"),
    ];
    Row { id: &format!("p-{index}"), title, subtitle: text(page, "about"), icon: kit::icon("document", "orange"), accessories: vec![kit::note(category)], actions }.build()
}

fn nothing(screen: &Value, kind: &str) -> Value {
    let query = text(screen, "query");
    let hint = if query.is_empty() { String::new() } else { format!("Nothing matches “{query}”.") };
    ui::empty(kind, "No Results", &hint, &[])
}

impl App for GitLab {
    fn home(&self, command: &str) -> Value {
        json!({"kind": command, "search": if matches!(command, "index" | "docs") { "remote" } else { "here" }})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        let rows = match kind.as_str() {
            "page" => {
                screen["body"] = json!(page_text(text(screen, "url")).await?);
                return Ok(());
            }
            "pajamas" => stored(ctx, "design-pages", DAY, fetch_design()).await?,
            "svgs" => stored(ctx, "icons", 7 * DAY, fetch_icons()).await?,
            _ => {
                let typed = text(screen, "query").to_owned();
                let store = sdk::read_store(ctx, "search").await?;
                let last = text(&store, &kind);
                // An empty field brings back what was searched for the last time.
                let query = if typed.is_empty() { last } else { &typed };
                let rows = if kind == "docs" { search_docs(query, screen).await? } else { search_handbook(query).await? };
                if query != last {
                    let query = json!(query);
                    sdk::update_store(ctx, "search", move |store| {
                        store.as_object_mut().ok_or("The saved searches are damaged")?.insert(kind, query);
                        Ok(())
                    })
                    .await?;
                }
                json!(rows)
            }
        };
        screen["rows"] = rows;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let rows = kit::array(&screen["rows"]);
        match text(screen, "kind") {
            "page" => {
                let (title, url, body) = (text(screen, "title"), text(screen, "url"), text(screen, "body"));
                let actions = vec![view.action("Open in Browser", "open", url), kit::copy(view, "Copy URL", url, "URL Copied")];
                let category = match text(screen, "category") {
                    "" => String::new(),
                    category => format!("_{}_\n\n", ui::escape_markdown(category)),
                };
                let body = if body.is_empty() { "_No content is available for this page._" } else { body };
                (title.into(), kit::detail(&format!("# {}\n\n{category}{body}", ui::escape_markdown(title)), vec![], actions))
            }
            "svgs" => {
                let (found, more) = kit::visible(screen, rows.iter(), icon_words);
                let tiles: Vec<Value> = found.into_iter().map(|icon| icon_tile(icon, view)).collect();
                let mut props = kit::props(screen, "Search GitLab icons", more);
                (props["columns"], props["inset"]) = (json!(8), json!("large"));
                let children = if tiles.is_empty() {
                    nothing(screen, "Grid.EmptyView")
                } else {
                    ui::node("Grid.Section", json!({"title": "Icons", "subtitle": if text(screen, "query").is_empty() { rows.len().to_string() } else { String::new() }}), tiles)
                };
                ("GitLab Icons".into(), ui::node("Grid", props, vec![children]))
            }
            "pajamas" => {
                let (found, more) = kit::visible(screen, rows.iter(), |row| format!("{} {}", text(row, "category"), text(row, "title")));
                let mut groups: Vec<(&str, Vec<Value>)> = vec![];
                for (index, page) in found.into_iter().enumerate() {
                    let (category, row) = (text(page, "category"), page_row(index, page, view));
                    match groups.iter_mut().find(|(name, _)| *name == category) {
                        Some((_, rows)) => rows.push(row),
                        None => groups.push((category, vec![row])),
                    }
                }
                let mut children: Vec<Value> = groups.into_iter().filter_map(|(name, rows)| kit::section(name, "", rows)).collect();
                if children.is_empty() {
                    children.push(nothing(screen, "List.EmptyView"));
                }
                ("GitLab Design System".into(), kit::list(children, kit::props(screen, "Search the GitLab design system", more)))
            }
            kind => {
                let found: Vec<Value> = rows.iter().enumerate().map(|(index, page)| page_row(index, page, view)).collect();
                let children = kit::section("Results", &found.len().to_string(), found).unwrap_or_else(|| nothing(screen, "List.EmptyView"));
                let (title, hint) = if kind == "docs" { ("GitLab Docs", "Search the GitLab documentation") } else { ("GitLab Handbook", "Search the GitLab handbook") };
                (title.into(), kit::list(vec![children], kit::props(screen, hint, false)))
            }
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_service_is_read_from_the_page() {
        let cloud = STANDARD_NO_PAD.encode("eu.cloud.example$abc-1$kibana");
        let page = |cloud: &str| format!("<script>const ELASTIC_CLOUD_ID=\"name:{cloud}\",ELASTIC_KEY = \"public==\",ELASTIC_INDEX=\"docs-v3\"</script>");
        assert_eq!(search_service(&page(&format!("{cloud}%3D"))).unwrap(), json!({"url": "https://abc-1.eu.cloud.example/docs-v3/_search", "key": "public=="}));
        for bad in [page("!"), page(&STANDARD_NO_PAD.encode("evil.example/x?$a")), page(&STANDARD_NO_PAD.encode("one")), "ELASTIC_CLOUD_ID".into(), String::new()] {
            assert_eq!(search_service(&bad), None, "{bad}");
        }
    }

    #[test]
    fn hits_become_rows() {
        let hit = json!({"url": "https://handbook.gitlab.com/a/", "hierarchy": {"lvl0": "Hand &amp; Book", "lvl1": "A", "lvl2": "B", "lvl3": null}, "content": "x", "_snippetResult": {"content": {"value": "a <em>b</em> 👋"}}});
        assert_eq!(handbook_hit(&hit), json!({"title": "B", "about": "a b 👋", "category": "Hand & Book", "url": "https://handbook.gitlab.com/a/"}));
        assert_eq!(handbook_hit(&json!({"url": "u"}))["title"], "u");
        let hit = json!({"_source": {"title": "", "page_title": "Раннер", "url_path": "/runner/", "content": "text\nmore"}});
        assert_eq!(docs_hit(&hit), json!({"title": "Раннер", "about": "text more", "category": "", "url": "https://docs.gitlab.com/runner/"}));
        assert_eq!(docs_query("")["query"], json!({"match_all": {}}));
        assert_eq!(docs_query("a")["query"]["bool"]["should"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn the_navigation_becomes_pages() {
        let navigation = json!([
            {"title": "Product", "items": [
                {"title": "Start", "path": "/start"},
                {"title": "Parts", "path": "parts", "items": [
                    {"title": "Button", "path": "button"},
                    {"title": "More", "items": [{"title": "Tab", "path": "tab"}]},
                    {"title": "Else", "path": "https://a.example/"},
                ]},
            ]},
            {"title": "Empty"}, 5,
        ]);
        let pages = design_pages(&navigation);
        let seen: Vec<_> = pages.iter().map(|p| [text(p, "title"), text(p, "category"), text(p, "url")]).collect();
        assert_eq!(seen, [
            ["Start", "Product", "https://design.gitlab.com/start"],
            ["Button", "Product / Parts", "https://design.gitlab.com/parts/button"],
            ["Tab", "Product / Parts", "https://design.gitlab.com/parts/tab"],
        ]);
        assert!(design_pages(&Value::Null).is_empty());
    }

    #[test]
    fn the_sprite_becomes_icons() {
        let sprite = "<svg><symbol viewBox=\"0 0 24 24\" id=\"tab-two\" xmlns=\"x\"><path d=\"M1\"/></symbol><symbol id=\"abuse\" viewBox=\"evil&quot;\"><g/></symbol><symbol id=\"cut\"><g>";
        let found = icons(sprite);
        assert_eq!(found.iter().map(|icon| text(icon, "name")).collect::<Vec<_>>(), ["abuse", "tab-two"]);
        assert_eq!(svg(&found[1], ""), "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M1\"/></svg>");
        assert_eq!(text(&found[0], "shape"), "0 0 16 16");
        assert_eq!(icon_words(&found[1]), "tab-two tab two tabtwo");
    }

    #[test]
    fn only_pages_of_gitlab_are_fetched() {
        assert!(is_gitlab("https://docs.gitlab.com/a#b") && is_gitlab("https://gitlab.com/"));
        for other in ["http://docs.gitlab.com/", "https://evilgitlab.com/", "https://gitlab.com.example/", "x"] {
            assert!(!is_gitlab(other), "{other}");
        }
    }
}
