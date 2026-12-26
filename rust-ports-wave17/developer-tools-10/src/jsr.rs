//! JSR: searches the JavaScript registry and shows packages, their versions and readmes.
//!
//! jsr.io searches through Algolia with settings that its homepage hands to every visitor. They
//! are read from there when needed and kept in memory only.
use crate::kit::{self, App, Fact, Fault, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use std::sync::Mutex;
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://jsr.io";
const API: &str = "https://api.jsr.io";
/// Name in the registry's answers, name on screen.
const RUNTIMES: [(&str, &str); 5] = [("node", "Node"), ("deno", "Deno"), ("browser", "Browser"), ("workerd", "Worker"), ("bun", "Bun")];
/// Dependencies and dependents shown on a package page.
const LISTED: usize = 10;

struct Jsr;

#[derive(Clone, PartialEq, Debug)]
struct Search {
    app: String,
    key: String,
    index: String,
}

static SEARCH: Mutex<Option<Search>> = Mutex::new(None);

/// The search settings in the homepage: a JSON list inside a JSON string, in which an object
/// names the positions of its values.
fn search_settings(html: &str) -> Option<Search> {
    for (start, _) in html.match_indices("\"[[").take(50) {
        let Some(Ok(raw)) = serde_json::Deserializer::from_str(&html[start..]).into_iter::<String>().next() else { continue };
        let Ok(list) = serde_json::from_str::<Vec<Value>>(&raw) else { continue };
        let found = list.iter().find_map(|entry| {
            let value = |name: &str| {
                let value = list.get(usize::try_from(entry[name].as_u64()?).ok()?)?.as_str()?;
                kit::plain_name(value).then(|| value.to_owned())
            };
            Some(Search { app: value("appId")?, key: value("apiKey")?, index: value("indexName")? })
        });
        // The application id becomes part of a host name.
        if let Some(found) = found.filter(|found| found.app.bytes().all(|b| b.is_ascii_alphanumeric())) {
            return Some(found);
        }
    }
    None
}

async fn settings(renew: bool) -> Result<Search, Fault> {
    let known = kit::lock(&SEARCH).clone();
    if let Some(known) = known.filter(|_| !renew) {
        return Ok(known);
    }
    let html = kit::fetch_text(&format!("{SITE}/"), "JSR", web::JSON_LIMIT).await?;
    let found = search_settings(&html).ok_or_else(|| Fault::titled("Search Not Available", "JSR changed how its website searches. Look the package up on jsr.io.").link("Open JSR", SITE))?;
    *kit::lock(&SEARCH) = Some(found.clone());
    Ok(found)
}

/// What the user typed: words, a scope and runtimes.
#[derive(Debug, PartialEq, Default)]
struct Query {
    words: String,
    scope: String,
    runtimes: Vec<&'static str>,
}

impl Query {
    /// `scope:std`, `@std` and `@std/` choose a scope, `runtime:deno` a runtime.
    fn read(text: &str, scope: &str) -> Self {
        let mut query = Self { scope: scope.into(), ..Self::default() };
        let mut words = vec![];
        for word in text.split_whitespace() {
            let runtime = word.strip_prefix("runtime:").map(|name| if name == "browsers" { "browser" } else { name });
            if let Some((name, _)) = RUNTIMES.iter().find(|(name, _)| runtime == Some(*name)) {
                query.runtimes.push(name);
            } else if let Some(name) = word.strip_prefix("scope:").filter(|name| !name.is_empty()) {
                query.scope = name.into();
            } else {
                words.push(word);
            }
        }
        query.words = words.join(" ");
        if let Some(name) = query.words.strip_prefix('@').map(|name| name.strip_suffix('/').unwrap_or(name)).filter(|name| kit::plain_name(name)) {
            query.scope = name.into();
            query.words = String::new();
        }
        query
    }

    fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The same search on the website.
    fn page(&self) -> String {
        let mut text = self.words.clone();
        if !self.scope.is_empty() {
            text.push_str(&format!(" scope:{}", self.scope));
        }
        for runtime in &self.runtimes {
            text.push_str(&format!(" runtime:{runtime}"));
        }
        format!("{SITE}/packages?search={}", encode_component(text.trim()))
    }

    fn filters(&self) -> String {
        let scope = (!self.scope.is_empty()).then(|| format!("scope:\"{}\"", self.scope));
        scope.into_iter().chain(self.runtimes.iter().map(|name| format!("runtimeCompat.{name}:true"))).collect::<Vec<_>>().join(" AND ")
    }
}

/// A package as it is shown, from a search hit or from the registry.
fn slim(package: &Value) -> Option<Value> {
    let (scope, name) = (kit::text(package, "scope"), kit::text(package, "name"));
    if !kit::plain_name(scope) || !kit::plain_name(name) {
        return None;
    }
    let runs: Vec<&str> = RUNTIMES.iter().filter(|(key, _)| package["runtimeCompat"][key] == true).map(|(key, _)| *key).collect();
    Some(json!({"scope": scope, "name": name, "about": kit::line(&package["description"]), "runs": runs, "score": package["score"].as_u64().map(|score| score.min(100))}))
}

async fn find(query: &Query) -> Result<Value, Fault> {
    // No scope has such a name, and it must not end the quotes in the filter.
    if !query.scope.is_empty() && !kit::plain_name(&query.scope) {
        return Ok(json!([]));
    }
    let mut renew = false;
    loop {
        let search = settings(renew).await?;
        let url = format!("https://{}-dsn.algolia.net/1/indexes/{}/query", search.app.to_lowercase(), search.index);
        let body = json!({"query": query.words, "filters": query.filters(), "hitsPerPage": 50});
        let request = web::Request::post(url, body).header("X-Algolia-Application-Id", search.app).header("X-Algolia-API-Key", search.key);
        let reply = request.send().await?;
        if matches!(reply.status, 401 | 403) && !renew {
            // JSR has new settings since they were read.
            renew = true;
            continue;
        }
        let answer = kit::judge(&reply, "The search of JSR")?;
        let hits = answer["hits"].as_array().ok_or_else(|| kit::unreadable("The search of JSR"))?;
        return Ok(hits.iter().take(100).filter_map(slim).collect());
    }
}

/// The featured and the newest packages. The registry only names them, so each is looked up.
async fn front_page() -> Result<Value, Fault> {
    let stats = kit::fetch(&format!("{API}/stats"), "JSR").await?;
    let section = |name: &'static str| {
        let named: Vec<Value> = kit::array(&stats[name]).iter().take(30).filter_map(slim).collect();
        kit::fan_out(named, 10, |package| async move {
            let url = api(&package, "");
            // Without its details it can still be opened.
            kit::fetch(&url, "JSR").await.ok().as_ref().and_then(slim).unwrap_or(package)
        })
    };
    let (featured, newest) = tokio::join!(section("featured"), section("newest"));
    if featured.is_empty() && newest.is_empty() {
        return Err(kit::unreadable("JSR"));
    }
    Ok(json!({"featured": featured, "newest": newest}))
}

fn api(package: &Value, more: &str) -> String {
    format!("{API}/scopes/{}/packages/{}{more}", kit::text(package, "scope"), kit::text(package, "name"))
}

fn full_name(package: &Value) -> String {
    format!("@{}/{}", kit::text(package, "scope"), kit::text(package, "name"))
}

fn site(package: &Value) -> String {
    format!("{SITE}/{}", full_name(package))
}

/// Lists come bare or inside an object.
fn items(answer: &Value) -> &[Value] {
    kit::array(if answer.is_array() { answer } else { &answer["items"] })
}

fn downloads(points: &Value) -> u64 {
    kit::array(points).iter().filter_map(|point| point["count"].as_u64()).fold(0, u64::saturating_add)
}

fn bytes(size: u64) -> String {
    #[allow(clippy::cast_precision_loss)] // it is shown with one decimal
    let size_f = size as f64;
    match size {
        0..=1023 => format!("{size} B"),
        1024..=1_048_575 => format!("{:.1} KB", size_f / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", size_f / 1_048_576.0),
        _ => format!("{:.1} GB", size_f / 1_073_741_824.0),
    }
}

/// Everything a package page shows.
async fn details(package: &Value) -> Result<Value, Fault> {
    let found = kit::fetch(&api(package, ""), "JSR").await?;
    let latest = kit::line(&found["latestVersion"]);
    let version = encode_component(&latest);
    let scope = format!("{API}/scopes/{}/packages?limit=1", kit::text(package, "scope"));
    let (versions_url, downloads_url) = (api(package, "/versions"), api(package, "/downloads"));
    let (dependents_url, dependencies_url) = (api(package, "/dependents?limit=100"), api(package, &format!("/versions/{version}/dependencies?limit=100")));
    let files_url = format!("{}/{version}_meta.json", site(package));
    // A part that fails is left out; the package itself is there.
    let optional = |url: String, limit: usize| async move {
        if latest.is_empty() && (url.contains("/versions//") || url.ends_with("/_meta.json")) {
            return Value::Null;
        }
        let reply = web::Request::get(url).follow().limit(limit).send().await;
        reply.ok().filter(web::Reply::ok).and_then(|reply| reply.json().ok()).unwrap_or_default()
    };
    let normal = web::JSON_LIMIT;
    let (siblings, versions, loads, dependents, dependencies, files) = tokio::join!(
        optional.clone()(scope, normal),
        optional.clone()(versions_url, normal),
        optional.clone()(downloads_url, normal),
        optional.clone()(dependents_url, normal),
        optional.clone()(dependencies_url, normal),
        optional(files_url, 4 * normal)
    );
    let latest = kit::text(&found, "latestVersion");
    let current = items(&versions).iter().find(|entry| entry["version"] == latest);
    let mut needs: Vec<(String, String)> = vec![];
    for need in items(&dependencies) {
        let (kind, name, path) = (kit::line(&need["kind"]), kit::line(&need["name"]), kit::line(&need["path"]));
        let url = match kind.as_str() {
            "jsr" => format!("{SITE}/{name}"),
            "npm" => format!("https://www.npmjs.com/package/{name}"),
            _ => String::new(),
        };
        let shown = format!("{kind}:{name}{}{path}", if path.is_empty() { "" } else { "/" });
        if !name.is_empty() && !needs.iter().any(|(known, _)| *known == shown) {
            needs.push((shown, url));
        }
    }
    let mut users: Vec<(String, String)> = vec![];
    for user in items(&dependents) {
        let named = slim(&json!({"scope": user["scope"], "name": user["package"]}));
        if let Some(name) = named.as_ref().map(full_name).filter(|name| !users.iter().any(|(known, _)| known == name)) {
            let url = format!("{SITE}/{name}");
            users.push((name, url));
        }
    }
    let count = |stated: &Value, counted: usize| stated.as_u64().unwrap_or(counted as u64);
    let manifest = files["manifest"].as_object();
    let size = manifest.map(|files| (files.len(), files.values().filter_map(|file| file["size"].as_u64()).fold(0, u64::saturating_add)));
    let (owner, repository) = (kit::text(&found["githubRepository"], "owner"), kit::text(&found["githubRepository"], "name"));
    let github = (kit::plain_name(owner) && kit::plain_name(repository)).then(|| format!("https://github.com/{owner}/{repository}"));
    Ok(json!({
        "package": slim(&found).unwrap_or_else(|| package.clone()), "archived": found["isArchived"] == true, "siblings": siblings["total"].as_u64(),
        "published": current.map(|entry| kit::line(&entry["createdAt"])), "created": kit::line(&found["createdAt"]), "latest": ui::clean_line(latest, 200),
        "versions": found["versionCount"].as_u64(), "downloads": loads["total"].is_array().then(|| downloads(&loads["total"])),
        "files": size.map(|(files, _)| files), "size": size.map(|(_, size)| size), "entries": files["exports"].as_object().map(serde_json::Map::len),
        "needs": needs.iter().take(LISTED).collect::<Vec<_>>(), "need_count": count(&found["dependencyCount"], needs.len()),
        "users": users.iter().take(LISTED).collect::<Vec<_>>(), "user_count": count(&found["dependentCount"], users.len()), "github": github,
        "readme": (found["readmeSource"] == "readme" && !latest.is_empty()).then(|| current.map_or("/README.md", |entry| readme_path(kit::text(entry, "readmePath")))),
    }))
}

/// Only a plain path below the package.
fn readme_path(path: &str) -> &str {
    let good = path.strip_prefix('/').is_some_and(|rest| rest.split('/').all(kit::plain_name));
    if good { path } else { "/README.md" }
}

async fn versions(package: &Value) -> Result<Value, Fault> {
    let (list_url, loads_url) = (api(package, "/versions"), api(package, "/downloads"));
    let (list, loads) = tokio::join!(kit::fetch(&list_url, "JSR"), kit::fetch(&loads_url, "JSR"));
    let (list, loads) = (list?, loads.unwrap_or_default());
    let row = |entry: &Value| {
        let version = kit::line(&entry["version"]);
        let recent = kit::array(&loads["recentVersions"]).iter().find(|recent| recent["version"] == version);
        (!version.is_empty()).then(|| json!({"version": version, "updated": kit::line(&entry["updatedAt"]), "yanked": entry["yanked"] == true, "downloads": recent.map(|recent| downloads(&recent["downloads"]))}))
    };
    Ok(items(&list).iter().take(1000).filter_map(row).collect())
}

fn colour(score: u64) -> &'static str {
    match score {
        80.. => "green",
        50..=79 => "yellow",
        _ => "red",
    }
}

fn runs(package: &Value) -> Vec<&'static str> {
    RUNTIMES.iter().filter(|(key, _)| kit::array(&package["runs"]).iter().any(|run| run == key)).map(|(_, name)| *name).collect()
}

/// The commands that add a package, for the runtimes it works with.
fn install(package: &Value, view: &mut View) -> Vec<String> {
    let name = full_name(package);
    let commands = [
        ("Node", "npm", "npx jsr add"),
        ("Node", "Yarn", "yarn dlx jsr add"),
        ("Node", "pnpm", "pnpm dlx jsr add"),
        ("Deno", "Deno", "deno add"),
        ("Bun", "Bun", "bunx jsr add"),
    ];
    let runs = runs(package);
    let wanted = commands.into_iter().filter(|(runtime, ..)| runs.contains(runtime));
    wanted.map(|(_, title, command)| kit::copy(view, &format!("Copy Install Command for {title}"), &format!("{command} {name}"), "Install command copied")).collect()
}

fn row(screen: &Value, package: &Value, group: &str, view: &mut View) -> Value {
    let (name, page) = (full_name(package), site(package));
    let mut actions = vec![view.action("Show Details", "push", json!({"kind": "package", "item": package, "site": screen["site"]})), kit::open(view, "Open on JSR", &page)];
    if screen["site"] == true {
        actions.swap(0, 1);
    }
    actions.extend([
        kit::open(view, "Open Docs on JSR", &format!("{page}/doc")),
        view.action("Show Readme", "push", json!({"kind": "readme", "item": package})),
        view.action("Show Versions", "push", json!({"kind": "versions", "item": package})),
    ]);
    actions.extend(install(package, view));
    actions.push(kit::open(view, "Open Search on JSR", kit::text(screen, "page")));
    actions.push(kit::refresh(view));
    let score = package["score"].as_u64().unwrap_or(0);
    let row = Row {
        id: &format!("{group}{name}"),
        title: &name,
        subtitle: kit::text(package, "about"),
        icon: kit::icon("circle", colour(score)),
        extras: vec![runs(package).join(" · "), format!("{score}%")],
        actions,
        ..Row::default()
    };
    row.build()
}

fn search_page(screen: &Value, view: &mut View) -> (String, Value) {
    let scope = kit::text(screen, "scope");
    let title = if scope.is_empty() { "Search JSR Packages".into() } else { format!("Search JSR Packages in @{scope}") };
    let mut children = vec![];
    let mut group = |headline: &str, id: &str, packages: &Value, view: &mut View| {
        let rows: Vec<Value> = kit::array(packages).iter().map(|package| row(screen, package, id, view)).collect();
        if !rows.is_empty() {
            children.push(ui::section(headline, rows));
        }
    };
    if screen["rows"].is_array() {
        group("Packages", "", &screen["rows"], view);
    } else {
        group("Featured", "featured:", &screen["front"]["featured"], view);
        group("Newest", "newest:", &screen["front"]["newest"], view);
    }
    if children.is_empty() {
        let actions = [kit::open(view, "Open Search on JSR", kit::text(screen, "page")), kit::refresh(view)];
        children.push(kit::nothing("No Packages Found", "Try another search. scope:std or runtime:deno narrow it down.", &actions));
    }
    (title.clone(), kit::list(children, kit::props(screen, &title, false)))
}

fn facts(info: &Value) -> Vec<Fact> {
    let (package, now) = (&info["package"], Utc::now());
    let number = |key: &str| info[key].as_u64().map(kit::grouped);
    let mut scope = vec![(format!("@{}", kit::text(package, "scope")), String::new())];
    if info["archived"] == true {
        scope.push(("Archived".into(), "red".into()));
    }
    let latest = Some(kit::text(info, "latest")).filter(|latest| !latest.is_empty()).unwrap_or("unknown");
    let version = number("versions").map_or(latest.into(), |total| format!("{latest} ({total} total)"));
    let size = info["size"].as_u64().map(|size| format!("{} ({} files)", bytes(size), info["files"])).unwrap_or_default();
    let score = package["score"].as_u64().unwrap_or(0);
    let mut facts = vec![
        Fact::Tags("Scope", scope),
        Fact::Label("Last Published", kit::ago(kit::text(info, "published"), now)),
        Fact::Label("Created", kit::ago(kit::text(info, "created"), now)),
        Fact::Label("Version", version),
        Fact::Label("Downloads (90 Days)", number("downloads").unwrap_or_default()),
        Fact::Label("Size", size),
        Fact::Label("Entry Points", number("entries").unwrap_or_default()),
        Fact::Line,
        Fact::Tags("Score", vec![(format!("{score}%"), colour(score).into())]),
        Fact::Tags("Compatibility", runs(package).into_iter().map(|name| (name.to_owned(), String::new())).collect()),
        Fact::Label("Dependencies", number("need_count").unwrap_or_default()),
        Fact::Label("Dependents", number("user_count").unwrap_or_default()),
        Fact::Line,
        Fact::Link("JSR".into(), "View on jsr.io".into(), site(package)),
    ];
    facts.push(Fact::Link("GitHub".into(), "View on GitHub".into(), kit::text(info, "github").into()));
    facts
}

fn linked(title: &str, info: &Value, entries: &str, total: &str, more: &str) -> String {
    let shown = kit::array(&info[entries]);
    if shown.is_empty() {
        return String::new();
    }
    let total = info[total].as_u64().unwrap_or(0);
    let mut out = format!("\n## {title} ({total})\n\n");
    for entry in shown {
        let name = ui::escape_markdown(entry[0].as_str().unwrap_or_default());
        match web::safe_link(entry[1].as_str().unwrap_or_default()) {
            Some(url) => out.push_str(&format!("- [{name}](<{url}>)\n")),
            None => out.push_str(&format!("- {name}\n")),
        }
    }
    let hidden = total.saturating_sub(shown.len() as u64);
    if hidden > 0 {
        out.push_str(&format!("- [{hidden} more](<{}/{more}>)\n", site(&info["package"])));
    }
    out
}

fn package_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (info, package) = (&screen["info"], &screen["info"]["package"]);
    let (name, page) = (full_name(package), site(package));
    let mut markdown = format!("## {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(kit::text(package, "about")));
    let mut actions = vec![];
    if screen["kind"] == "readme" {
        markdown = screen["readme"].as_str().map_or(format!("{markdown}\n*This package has no readme.*"), str::to_owned);
    } else {
        markdown.push_str(&linked("Dependencies", info, "needs", "need_count", "dependencies"));
        markdown.push_str(&linked("Dependents", info, "users", "user_count", "dependents"));
        actions.push(view.action("Show Readme", "push", json!({"kind": "readme", "item": package})));
        actions.push(view.action("Show Versions", "push", json!({"kind": "versions", "item": package})));
        if let Some(total) = info["siblings"].as_u64().filter(|total| *total > 1) {
            let scope = kit::text(package, "scope");
            actions.push(view.action(&format!("Show All {total} Packages of @{scope}"), "push", search_screen(scope, &screen["site"])));
        }
    }
    actions.push(kit::open(view, "Open on JSR", &page));
    actions.push(kit::open(view, "Open Docs on JSR", &format!("{page}/doc")));
    if let Some(github) = info["github"].as_str() {
        actions.push(kit::open(view, "Open GitHub Repository", github));
    }
    actions.extend(install(package, view));
    actions.push(kit::refresh(view));
    (name, kit::detail(&markdown, facts(info), actions))
}

fn versions_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (name, now, mut rows) = (full_name(&screen["item"]), Utc::now(), vec![]);
    for entry in kit::array(&screen["rows"]) {
        let version = kit::text(entry, "version");
        let actions = vec![
            kit::open(view, "Open This Version on JSR", &format!("{SITE}/{name}@{}", encode_component(version))),
            kit::copy(view, "Copy Import from esm.sh", &format!("import {{  }} from \"https://esm.sh/jsr/{name}@{version}\""), "Import copied"),
            kit::refresh(view),
        ];
        let loads = entry["downloads"].as_u64().map(|count| format!("{} downloads", kit::grouped(count))).unwrap_or_default();
        let yanked = if entry["yanked"] == true { "Yanked" } else { "" };
        let extras = vec![yanked.into(), loads, kit::ago(kit::text(entry, "updated"), now)];
        rows.push(Row { id: version, title: version, icon: kit::icon("download", "secondaryText"), extras, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let refresh = kit::refresh(view);
        rows.push(kit::nothing("No Versions", "This package has no published version yet.", &[refresh]));
    }
    (format!("Versions of {name}"), kit::list(rows, json!({"searchBarPlaceholder": "Search versions"})))
}

fn search_screen(scope: &str, site: &Value) -> Value {
    json!({"kind": "search", "search": "remote", "query": "", "scope": scope, "site": site})
}

impl App for Jsr {
    fn home(&self, _: &str, payload: &Value) -> Value {
        search_screen("", &json!(payload["preferences"]["openWebsiteByDefault"] == true))
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match kit::text(screen, "kind") {
            "versions" => screen["rows"] = versions(&screen["item"]).await?,
            "package" | "readme" => {
                let info = details(&screen["item"]).await?;
                if let Some(path) = info["readme"].as_str().filter(|_| screen["kind"] == "readme") {
                    let url = format!("{}/{}{path}", site(&info["package"]), encode_component(kit::text(&info, "latest")));
                    screen["readme"] = json!(kit::fetch_text(&url, "JSR", 1024 * 1024).await?);
                }
                screen["info"] = info;
            }
            _ => {
                let query = Query::read(kit::text(screen, "query"), kit::text(screen, "scope"));
                screen["page"] = json!(query.page());
                if query.is_empty() {
                    screen["rows"] = Value::Null;
                    // While the user types, the front page need not be asked for again.
                    if payload["actionId"].is_string() || !screen["front"].is_object() {
                        screen["front"] = front_page().await?;
                    }
                } else {
                    screen["rows"] = find(&query).await?;
                }
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "versions" => versions_page(screen, view),
            "package" | "readme" => package_page(screen, view),
            _ => search_page(screen, view),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Jsr, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_homepage_names_the_search() {
        let html = r#"<script>x("[[1]]"); boot({A},"[[1,4],{\"slots\":2},{\"appId\":3,\"apiKey\":4,\"indexName\":5,\"jumbo\":6},\"APP1\",\"key2\",\"prod_packages\",true]");</script>"#;
        assert_eq!(search_settings(html), Some(Search { app: "APP1".into(), key: "key2".into(), index: "prod_packages".into() }));
        for bad in ["", "\"[[", "\"[[1]]\"", r#""[[],{\"appId\":9,\"apiKey\":9,\"indexName\":9}]""#, r#""[[],{\"appId\":2,\"apiKey\":2,\"indexName\":2},\"evil.org/\"]""#, r#""[[],{\"appId\":2,\"apiKey\":2,\"indexName\":2},\"evil.org\"]""#] {
            assert_eq!(search_settings(bad), None, "{bad}");
        }
    }

    #[test]
    fn queries_are_understood() {
        let read = |text: &str| Query::read(text, "");
        assert_eq!(read("path scope:std runtime:bun"), Query { words: "path".into(), scope: "std".into(), runtimes: vec!["bun"] });
        assert_eq!((read("@std").scope, read("@std/").scope, read("@std/path").words), ("std".into(), "std".into(), "@std/path".into()));
        assert_eq!(read("runtime:browsers").filters(), "runtimeCompat.browser:true");
        assert_eq!(read("a scope:std runtime:deno").filters(), "scope:\"std\" AND runtimeCompat.deno:true");
        assert_eq!(read("путь scope:std").page(), format!("https://jsr.io/packages?search={}", encode_component("путь scope:std")));
        assert!(read("  ").is_empty() && !Query::read("", "std").is_empty() && !read("runtime:none").is_empty());
    }

    #[test]
    fn only_real_packages_are_shown() {
        assert!(slim(&json!({"scope": "a/b", "name": "x"})).is_none() && slim(&json!(5)).is_none());
        let package = slim(&json!({"scope": "std", "name": "path", "score": 900, "runtimeCompat": {"node": true, "bun": false}})).unwrap();
        assert_eq!((runs(&package), package["score"].as_u64(), full_name(&package)), (vec!["Node"], Some(100), "@std/path".into()));
        assert_eq!((readme_path("/docs/README.md"), readme_path("/../x"), readme_path("")), ("/docs/README.md", "/README.md", "/README.md"));
    }

    #[test]
    fn sizes_and_colours() {
        assert_eq!((bytes(12), bytes(2048), bytes(5 << 20), bytes(3 << 30)), ("12 B".into(), "2.0 KB".into(), "5.0 MB".into(), "3.0 GB".into()));
        assert_eq!((colour(80), colour(79), colour(49)), ("green", "yellow", "red"));
    }
}
