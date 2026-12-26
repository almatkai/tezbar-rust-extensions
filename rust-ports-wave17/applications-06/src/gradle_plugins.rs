//! Gradle Plugins: searches plugins.gradle.org, which has no interface other than its pages.
use crate::kit::{self, array, text, After, App, Call, Fact, Fault, Page, Row, View};
use ego_tree::iter::Edge;
use html5ever::tendril::{StrTendril, TendrilSink};
use scraper::{ElementRef, Html, HtmlTreeSink, Selector};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const SITE: &str = "https://plugins.gradle.org";
const SERVICE: &str = "The Gradle Plugin Portal";
const LIMIT: usize = 3 * 1024 * 1024;

fn find<'a>(root: ElementRef<'a>, what: &str) -> Option<ElementRef<'a>> {
    root.select(&Selector::parse(what).ok()?).next()
}

fn all<'a>(root: ElementRef<'a>, what: &str) -> Vec<ElementRef<'a>> {
    Selector::parse(what).map(|what| root.select(&what).collect()).unwrap_or_default()
}

/// The words of an element on one line.
fn words(element: ElementRef) -> String {
    ui::clean_line(&element.text().collect::<Vec<_>>().join(" "), 2_000)
}

fn line(root: ElementRef, what: &str) -> String {
    find(root, what).map(words).unwrap_or_default()
}

/// Where a link of the site leads, as a path below its address.
fn path(element: ElementRef) -> Option<String> {
    let url = url::Url::parse(SITE).ok()?.join(element.value().attr("href")?).ok()?;
    (url.host_str() == Some("plugins.gradle.org")).then(|| url[url::Position::BeforePath..].to_owned())
}

fn link(root: ElementRef, what: &str) -> String {
    find(root, what).and_then(|a| web::safe_link(a.value().attr("href")?)).unwrap_or_default()
}

/// Parses a page piece by piece. Every tag costs as much time as there are open ones around it, so
/// a page of endlessly nested tags would keep the computer busy for hours: `None` after two seconds.
fn parse(mut html: &str) -> Option<Html> {
    let since = Instant::now();
    let mut parser = html5ever::parse_document(HtmlTreeSink::new(Html::new_document()), Default::default());
    while !html.is_empty() {
        if since.elapsed() > Duration::from_secs(2) {
            return None;
        }
        let end = (0..=html.len().min(4096)).rev().find(|at| html.is_char_boundary(*at)).unwrap_or(html.len());
        let (piece, rest) = html.split_at(end);
        parser.process(StrTendril::from_slice(piece));
        html = rest;
    }
    let page = parser.finish();
    let mut depth = 0u32;
    for edge in page.root_element().traverse() {
        // Looking for something inside something else walks up all the way for every element.
        match edge {
            Edge::Open(_) => depth += 1,
            Edge::Close(_) => depth = depth.saturating_sub(1),
        }
        if depth > 300 {
            return None;
        }
    }
    Some(page)
}

/// The plugins of a page of results, and the path of the next page.
fn results(html: &str) -> Option<(Vec<Value>, Option<String>)> {
    let page = parse(html)?;
    let root = page.root_element();
    let table = find(root, "#search-results")?;
    let plugins = all(table, "tbody tr").into_iter().filter_map(|row| {
        let name = find(row, ".plugin-id a")?;
        let path = path(name).filter(|path| path.starts_with("/plugin/"))?;
        // The description stood inside the header once and stands beside it now.
        let about = line(row, "td p");
        let tags: Vec<String> = all(row, ".plugin-tag").into_iter().map(words).filter(|tag| !tag.is_empty()).take(12).collect();
        Some(json!({
            "id": words(name), "path": path, "about": about, "tags": tags,
            "version": line(row, ".latest-version"), "date": line(row, ".date").trim_matches(['(', ')']),
        }))
    });
    let plugins = plugins.collect();
    let next = all(root, ".page-link").into_iter().find(|a| words(*a).starts_with("Next")).and_then(path);
    Some((plugins, next.filter(|path| path.starts_with("/search?"))))
}

/// One plugin in one version.
fn plugin(html: &str) -> Option<Value> {
    let page = parse(html)?;
    let root = page.root_element();
    let name = line(root, "#plugin-id");
    if name.is_empty() {
        return None;
    }
    let heading = line(root, ".version-info h3");
    let shown = heading.trim_start_matches("Version").trim();
    let snippets: Vec<Value> = all(root, "pre code")
        .into_iter()
        .filter_map(|code| {
            let text = ui::bounded(&code.text().collect::<String>(), 20_000);
            let text = text.trim_matches('\n').trim_end().to_owned();
            // A snippet that is folded away has its title in the summary.
            let folded = code.ancestors().filter_map(ElementRef::wrap).find(|parent| parent.value().name() == "details");
            let title = folded.map(|parent| line(parent, "summary")).filter(|title| !title.is_empty());
            (!text.is_empty()).then(|| json!({"title": title.unwrap_or_else(|| "Using the plugins DSL".into()), "code": text}))
        })
        .take(12)
        .collect();
    let versions: Vec<Value> = all(root, ".other-versions .dropdown-menu a")
        .into_iter()
        .filter_map(|a| Some(json!({"name": words(a), "path": path(a).filter(|path| path.starts_with("/plugin/"))?})))
        .take(300)
        .collect();
    Some(json!({
        "name": name, "owner": line(root, "#plugin-owner-link"), "website": link(root, "#website"), "repository": link(root, "#vcsUrl"),
        "version": shown.trim_end_matches("(latest)").trim(), "latest": shown.ends_with("(latest)"),
        "date": line(root, ".version-created-date").trim_start_matches("Created").trim(),
        "about": line(root, "#plugin-version-description"), "snippets": snippets, "versions": versions,
    }))
}

async fn fetch(path: &str) -> Result<String, Fault> {
    let reply = kit::read(|| Request::get(format!("{SITE}{path}")).header("Accept", "text/html").limit(LIMIT)).await?;
    Ok(kit::accepted(reply, SERVICE)?.text())
}

/// Reads a page away from the thread that answers the app.
async fn parsed<T: Send + 'static>(html: String, read: fn(&str) -> Option<T>) -> Result<T, Fault> {
    let found = kit::blocking(move || Ok(read(&html))).await?;
    found.ok_or_else(|| Fault::titled("The Page Has Changed", format!("{SERVICE} answered, but Tezbar cannot find the plugins in its page. The website may look different now.")))
}

struct Gradle;

impl Gradle {
    async fn page(&self, screen: &mut Value, path: &str, first: bool) -> Result<(), Fault> {
        let (found, next) = parsed(fetch(path).await?, results).await?;
        let mut plugins = if first { vec![] } else { array(&screen["plugins"]).to_vec() };
        for plugin in found {
            if !plugins.iter().any(|known| known["id"] == plugin["id"]) {
                plugins.push(plugin);
            }
        }
        screen["more"] = json!(next.is_some() && plugins.len() < 500);
        screen["next"] = json!(next);
        screen["plugins"] = json!(plugins);
        Ok(())
    }
}

impl App for Gradle {
    fn home(&self, _call: Call) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, _call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "plugin" {
            let path = text(screen, "path").to_owned();
            screen["plugin"] = parsed(fetch(&path).await?, plugin).await?;
            return Ok(());
        }
        let path = kit::address("/search", &[("term", text(screen, "query").trim())]);
        self.page(screen, &path, true).await
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "plugin" { plugin_page(screen, view) } else { results_page(screen, view) }
    }

    async fn act(&self, call: Call<'_>, verb: &str, _data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "more" => {
                if let Some(next) = screen["next"].as_str().map(str::to_owned) {
                    self.page(screen, &next, false).await?;
                }
                Ok(After::Redraw)
            }
            "version" => {
                let path = call.field("value").to_owned();
                if !array(&screen["plugin"]["versions"]).iter().any(|version| version["path"] == path.as_str()) {
                    return Ok(After::Redraw);
                }
                // The version on the screen stays when the other one cannot be loaded.
                let other = parsed(fetch(&path).await?, plugin).await?;
                screen["plugin"] = other;
                screen["path"] = json!(path);
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn results_page(screen: &Value, view: &mut View) -> Page {
    let query = text(screen, "query");
    let refresh = kit::refresh(view, "Refresh");
    let more = (screen["more"] == true).then(|| view.action("Load More Plugins", "more", Value::Null));
    let rows: Vec<Value> = array(&screen["plugins"])
        .iter()
        .map(|plugin| {
            let (id, path) = (text(plugin, "id"), text(plugin, "path"));
            let mut actions = vec![
                view.action("Show Details", "push", json!({"kind": "plugin", "path": path})),
                view.action("Open in Browser", "open", format!("{SITE}{path}")),
                view.action("Copy Plugin ID", "copy", id),
                refresh.clone(),
            ];
            actions.extend(more.clone());
            let mut accessories: Vec<Value> = array(&plugin["tags"]).iter().take(3).map(|tag| kit::tag(tag.as_str().unwrap_or_default(), "blue")).collect();
            accessories.extend([kit::note(text(plugin, "version")), kit::note(text(plugin, "date"))]);
            Row { id, title: id, subtitle: text(plugin, "about"), accessories, actions, ..Row::default() }.build()
        })
        .collect();
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No Plugins Found", "Try other words.", &[refresh])]
    } else {
        vec![ui::section(if query.trim().is_empty() { "Newest Plugins" } else { "Results" }, rows)]
    };
    let mut props = kit::searching(query, "Search Gradle plugins");
    if screen["more"] == true {
        props["pagination"] = json!({"hasMore": true, "pageSize": 10});
    }
    Page::new("Gradle Plugins", kit::list(children, props))
}

fn plugin_page(screen: &Value, view: &mut View) -> Page {
    let (plugin, path) = (&screen["plugin"], text(screen, "path"));
    let (name, version) = (text(plugin, "name"), text(plugin, "version"));
    let (owner, date) = (text(plugin, "owner"), text(plugin, "date"));
    let versions = array(&plugin["versions"]);
    let mut actions = vec![];
    let mut rows = vec![];
    for (index, snippet) in array(&plugin["snippets"]).iter().enumerate() {
        let (title, code) = (text(snippet, "title"), text(snippet, "code"));
        let ids = vec![view.action("Copy Snippet", "copy", code)];
        actions.push((index, title, code, ids));
    }
    let mut shared = vec![view.action("Open in Browser", "open", format!("{SITE}{path}"))];
    let repository = text(plugin, "repository");
    if !repository.is_empty() {
        shared.push(view.action("Open Repository", "open", repository));
    }
    shared.push(view.action("Copy Plugin ID", "copy", name));
    shared.push(kit::refresh(view, "Refresh"));
    let facts = || {
        vec![
            Fact::label("Owner", owner),
            Fact::label("Version", if plugin["latest"] == true { format!("{version} (latest)") } else { version.to_owned() }),
            Fact::label("Released", date),
            Fact::link("Website", "Open", text(plugin, "website")),
            Fact::link("Repository", "Open", repository),
        ]
    };
    let about = text(plugin, "about");
    for (index, title, code, mut ids) in actions {
        ids.extend(shared.iter().cloned());
        let mut item = Row { id: &format!("snippet-{index}"), title, icon: kit::icon("‹›", "blue"), actions: ids, ..Row::default() }.build();
        kit::aside(&mut item, &format!("# {}\n\n{}\n\n## {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(about), ui::escape_markdown(title), kit::fence(code, "gradle")), facts());
        rows.push(item);
    }
    if rows.is_empty() {
        let mut item = Row { id: "about", title: "About", actions: shared, ..Row::default() }.build();
        kit::aside(&mut item, &format!("# {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(about)), facts());
        rows.push(item);
    }
    let mut props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search the ways to use this plugin"});
    if !versions.is_empty() {
        // The version on the screen may be missing in the list of the others.
        let mut options: Vec<(&str, &str)> = versions.iter().map(|one| (text(one, "path"), text(one, "name"))).collect();
        let selected = options.iter().find(|(_, one)| one.trim_end_matches("(latest)").trim() == version).map(|(path, _)| *path);
        if selected.is_none() {
            options.insert(0, (path, version));
        }
        props["searchBarAccessory"] = view.dropdown("Version", selected.unwrap_or(path), "version", options.into_iter());
    }
    Page::new(name, kit::list(rows, props))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Gradle, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESULTS: &str = r#"<table id="search-results"><thead><tr><th>Plugin</th></tr></thead><tbody>
        <tr><td><div class="plugin-header"><h3 class="plugin-id"><a href="/plugin/org.example.tea"> org.example.tea </a></h3><span class="plugin-tag">#tea</span></div>
            <p>Brews чай
             &amp; more</p></td><td><span class="latest-version">1.2</span><span class="date">(01 May 2026)</span></td></tr>
        <tr><td><h3 class="plugin-id"><a href="https://evil.example/plugin/x">x</a></h3></td></tr></tbody></table>
        <a class="page-link" href="/search?term=t&amp;page=0">Previous</a><a class="page-link" href="/search?term=t&amp;page=2">Next</a>"#;

    #[test]
    fn a_page_of_results_is_read() {
        let (plugins, next) = results(RESULTS).unwrap();
        assert_eq!(plugins, vec![json!({"id": "org.example.tea", "path": "/plugin/org.example.tea", "about": "Brews чай & more", "tags": ["#tea"], "version": "1.2", "date": "01 May 2026"})]);
        assert_eq!(next.as_deref(), Some("/search?term=t&page=2"));
        assert!(results("<html>Sign in</html>").is_none());
        assert_eq!(results(r#"<table id="search-results"><tbody></tbody></table>"#).unwrap().0.len(), 0);
    }

    #[test]
    fn a_plugin_is_read() {
        let html = r##"<h1 id="plugin-id">org.example.tea</h1><a id="plugin-owner-link"><img class="owner-avatar">Tea House</a>
            <a id="website" href="https://tea.example">w</a><a id="vcsUrl" href="javascript:alert(1)">v</a>
            <div class="version-info"><h3>Version 1.2 (latest)</h3></div><p class="version-created-date">Created 01 May 2026</p>
            <p id="plugin-version-description">Tea</p><pre><code class="language-gradle">plugins {
  id("org.example.tea") version "1.2"
}</code></pre><details><summary>The legacy method</summary><pre><code>apply(1)</code></pre></details>
            <div class="other-versions"><ul class="dropdown-menu"><li><a href="/plugin/org.example.tea/1.1">1.1</a></li></ul></div>"##;
        let found = plugin(html).unwrap();
        assert_eq!((text(&found, "owner"), text(&found, "version"), &found["latest"]), ("Tea House", "1.2", &json!(true)));
        assert_eq!((text(&found, "website"), text(&found, "repository")), ("https://tea.example/", ""));
        assert_eq!(found["snippets"][0]["code"], "plugins {\n  id(\"org.example.tea\") version \"1.2\"\n}");
        assert_eq!(found["snippets"][1], json!({"title": "The legacy method", "code": "apply(1)"}));
        assert_eq!(found["versions"], json!([{"name": "1.1", "path": "/plugin/org.example.tea/1.1"}]));
        assert_eq!(text(&found, "date"), "01 May 2026");
        assert!(plugin("<html></html>").is_none());
    }

    #[test]
    fn endless_nesting_is_given_up() {
        let since = Instant::now();
        assert!(parse(&"<div>".repeat(LIMIT / 5)).is_none());
        assert!(parse(&"<b>".repeat(400)).is_none());
        assert!(since.elapsed() < Duration::from_secs(10), "{:?}", since.elapsed());
    }
}
