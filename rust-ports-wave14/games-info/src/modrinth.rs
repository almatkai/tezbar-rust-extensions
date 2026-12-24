//! Modrinth: search Minecraft mods and packs, read about them and get their files.
use crate::shared::{self, Step};
use chrono::Utc;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.modrinth.com/v2";
const SITE: &str = "https://modrinth.com";
const PAGE: i64 = 50;

const TYPES: [(&str, &str); 6] = [
    ("datapack", "Data Packs"),
    ("mod", "Mods"),
    ("modpack", "Modpacks"),
    ("plugin", "Plugins"),
    ("resourcepack", "Resource Packs"),
    ("shader", "Shaders"),
];
const SORTS: [(&str, &str); 5] = [
    ("relevance", "Best Matches"),
    ("downloads", "Most Downloaded"),
    ("follows", "Most Popular"),
    ("newest", "Recently Added"),
    ("updated", "Recently Updated"),
];
const LOADERS: [(&str, &str); 15] = [
    ("fabric", "Fabric"),
    ("forge", "Forge"),
    ("neoforge", "NeoForge"),
    ("quilt", "Quilt"),
    ("bukkit", "Bukkit"),
    ("bungeecord", "BungeeCord"),
    ("datapack", "Data Pack"),
    ("folia", "Folia"),
    ("paper", "Paper"),
    ("purpur", "Purpur"),
    ("spigot", "Spigot"),
    ("sponge", "Sponge"),
    ("velocity", "Velocity"),
    ("waterfall", "Waterfall"),
    ("minecraft", "Minecraft"),
];

fn pick(options: &[(&'static str, &'static str)], value: &str, fallback: usize) -> (&'static str, &'static str) {
    options.iter().find(|(key, _)| *key == value).copied().unwrap_or(options[fallback])
}

fn loader_name(id: &str) -> String {
    LOADERS.iter().find(|(key, _)| *key == id).map(|(_, name)| (*name).to_owned()).unwrap_or_else(|| shared::capital(id))
}

fn loader_tags(kind: &str, loaders: &Value) -> Option<Value> {
    let words: Vec<(String, &str)> =
        shared::list(loaders).iter().take(30).map(|loader| (loader_name(&shared::show(loader)), "blue")).collect();
    shared::tags(kind, "Platforms", &words)
}

/// A finished release such as "1.21.4", not "26.2-rc-1" or "24w14a".
fn release(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let version = (parts.next()??, parts.next().unwrap_or(Some(0))?, parts.next().unwrap_or(Some(0))?);
    parts.next().is_none().then_some(version)
}

fn plain((major, minor, patch): (u32, u32, u32)) -> String {
    if patch == 0 { format!("{major}.{minor}") } else { format!("{major}.{minor}.{patch}") }
}

fn newest(versions: &Value) -> String {
    shared::list(versions).iter().filter_map(|v| release(v.as_str()?)).max().map(plain).unwrap_or_default()
}

/// "1.21.1, 1.21.2, 1.21.3, 1.20" as "1.21.1-1.21.3" and "1.20", newest first.
fn ranges(versions: &Value) -> Vec<String> {
    let mut lines: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
    for (major, minor, patch) in shared::list(versions).iter().filter_map(|v| release(v.as_str()?)) {
        lines.entry((major, minor)).or_default().push(patch);
    }
    let mut out = vec![];
    for ((major, minor), mut patches) in lines {
        patches.sort_unstable();
        patches.dedup();
        for run in patches.chunk_by(|a, b| a.checked_add(1) == Some(*b)) {
            let name = |patch: u32| plain((major, minor, patch));
            out.extend(match run {
                [only] => Some(name(*only)),
                [low, .., high] => Some(format!("{}-{}", name(*low), name(*high))),
                [] => None,
            });
        }
    }
    out.reverse();
    out
}

fn when(raw: &Value) -> String {
    raw.as_str().and_then(shared::utc).map(|time| shared::ago(time, Utc::now())).unwrap_or_default()
}

fn number(raw: &Value) -> String {
    shared::int(raw).map(shared::grouped).unwrap_or_default()
}

fn page_of(kind: &str, slug: &str) -> String {
    format!("{SITE}/{kind}/{slug}")
}

async fn api(url: &str, fresh: bool) -> Result<Arc<Value>, String> {
    // Projects with thousands of versions have long answers.
    let load = async { shared::send("Modrinth", web::Request::get(url).limit(24 * 1024 * 1024).timeout(20)).await?.json() };
    shared::cached(url, shared::age(fresh), load).await
}

async fn search(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let (kind, kind_name) = pick(&TYPES, ui::text(screen, "type"), 1);
    let (sort, sort_name) = pick(&SORTS, ui::text(screen, "sort"), 0);
    let wanted = PAGE * shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 2);
    if !query.is_empty() {
        shared::settle_typing().await;
    }
    let facets = json!([[format!("project_type:{kind}")]]).to_string();
    let url = shared::address(
        &format!("{API}/search"),
        &[("query", query), ("facets", &facets), ("index", sort), ("limit", &wanted.to_string())],
    );
    let data = api(&url, fresh).await?;
    let mut view = ui::View::default();
    let dropdown = shared::choice(&mut view, "Project type", kind, "type", Some("type"), &shared::pairs(&TYPES));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let sorts: Vec<String> = SORTS
        .iter()
        .filter(|(key, _)| *key != sort)
        .map(|(key, name)| view.action(&format!("Sort by {name}"), "set", json!({"sort": key, "pages": 1})))
        .collect();
    let rows: Vec<Value> = shared::list(&data["hits"])
        .iter()
        .take(wanted as usize)
        .filter_map(|hit| {
            let slug = shared::first(&[shared::id(&hit["slug"]), shared::id(&hit["project_id"])]);
            if slug.is_empty() {
                return None;
            }
            let title = shared::first(&[shared::show(&hit["title"]), slug.clone()]);
            let page = page_of(kind, &slug);
            let mut actions = vec![
                view.action("View Details", "push", json!({"v": "project", "slug": slug, "name": title, "type": kind})),
                view.action("Open in Browser", "open", page.as_str()),
                view.action("View All Versions", "push", versions_screen(&slug, &title, kind)),
                view.action("Copy URL to Clipboard", "copy", page.as_str()),
                refresh.clone(),
            ];
            actions.extend(sorts.iter().cloned());
            let row = shared::row(&slug, &title, &newest(&hit["versions"]), &shared::picture(&hit["icon_url"]), &[], &actions);
            Some(shared::with_detail(row, &ui::escape_markdown(&shared::show(&hit["description"])), hit_facts(hit)))
        })
        .collect();
    if rows.is_empty() {
        let text = format!("Modrinth has no {} that match “{}”.", kind_name.to_lowercase(), ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "Nothing found", &text, &[refresh], Some(dropdown)));
    }
    let more = wanted < PAGE * 2 && shared::int(&data["total_hits"]).is_some_and(|total| total > wanted);
    let props = json!({
        "isShowingDetail": true, "searchBarPlaceholder": format!("Search {}", kind_name.to_lowercase()),
        "searchBarAccessory": dropdown, "actionIds": [refresh], "pagination": {"hasMore": more, "pageSize": PAGE},
    });
    let root = ui::node("List", props, vec![ui::section(sort_name, rows)]);
    Ok(shared::finish(state, view, "Modrinth", root))
}

fn hit_facts(hit: &Value) -> Vec<Value> {
    const KIND: &str = "List.Item.Detail";
    let author = shared::show(&hit["author"]);
    let mut rows = vec![];
    if !author.is_empty() {
        let page = format!("{SITE}/user/{}", tezbar_extension_sdk::encode_component(&author));
        rows.extend(shared::link(KIND, "Author", &author, &page));
    }
    rows.extend(shared::labels(
        KIND,
        &[("Downloads", number(&hit["downloads"])), ("Last Updated", when(&hit["date_modified"]))],
    ));
    // The search mixes platforms with topics.
    let platforms: Vec<&Value> =
        shared::list(&hit["categories"]).iter().filter(|c| LOADERS.iter().any(|(key, _)| *c == key)).collect();
    rows.extend(loader_tags(KIND, &json!(platforms)));
    rows
}

fn versions_screen(slug: &str, name: &str, kind: &str) -> Value {
    json!({"v": "versions", "slug": slug, "name": name, "type": kind, "loader": "all-loaders", "q": ""})
}

async fn project(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (slug, kind) = (ui::text(screen, "slug"), ui::text(screen, "type"));
    let data = api(&format!("{API}/project/{slug}"), fresh).await?;
    let name = shared::first(&[shared::show(&data["title"]), shared::show(&screen["name"])]);
    let mut view = ui::View::default();
    let page = page_of(kind, slug);
    let mut actions = vec![
        view.action("Open in Browser", "open", page.as_str()),
        view.action("View All Versions", "push", versions_screen(slug, &name, kind)),
        view.action("Copy URL to Clipboard", "copy", page.as_str()),
    ];
    let mut links = vec![];
    for (action, label, key) in [
        ("Report Issues", "Issues", "issues_url"),
        ("View Source", "Source", "source_url"),
        ("Open Wiki", "Wiki", "wiki_url"),
        ("Join the Discord", "Discord", "discord_url"),
    ] {
        if let Some(link) = web::safe_link(ui::text(&data, key)) {
            links.extend(shared::link("Detail", label, action, &link));
            actions.push(view.action(action, "open", link));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let versions: Vec<(String, &str)> = ranges(&data["game_versions"]).into_iter().take(40).map(|range| (range, "secondaryText")).collect();
    let sides: Vec<(String, &str)> = [("client_side", "Client"), ("server_side", "Server")]
        .iter()
        .filter(|(key, _)| matches!(ui::text(&data, key), "required" | "optional"))
        .map(|(key, side)| (format!("{side} ({})", ui::text(&data, key)), "secondaryText"))
        .collect();
    let mut rows: Vec<Value> = vec![];
    rows.extend(shared::tags("Detail", "Compatible Versions", &versions));
    rows.extend(loader_tags("Detail", &data["loaders"]));
    rows.extend(shared::tags("Detail", "Supported Environments", &sides));
    rows.push(shared::separator("Detail"));
    rows.extend(shared::labels(
        "Detail",
        &[
            ("Downloads", number(&data["downloads"])),
            ("Followers", number(&data["followers"])),
            ("License", shared::first(&[shared::show(&data["license"]["name"]), shared::show(&data["license"]["id"])])),
            ("Last Updated", when(&data["updated"])),
        ],
    ));
    rows.extend(links);
    let body = shared::html_to_markdown(&ui::bounded(ui::text(&data, "body"), 200_000));
    let body = if body.is_empty() { ui::escape_markdown(&shared::show(&data["description"])) } else { body };
    let root = shared::detail(&format!("# {}\n\n{body}", ui::escape_markdown(&name)), &actions, rows);
    Ok(shared::finish(state, view, &name, root))
}

fn file_of(version: &Value) -> Option<String> {
    let files = shared::list(&version["files"]);
    let file = files.iter().find(|file| file["primary"] == true).or_else(|| files.first())?;
    web::safe_link(ui::text(file, "url"))
}

fn version_actions(view: &mut ui::View, version: &Value, page: &str) -> Vec<String> {
    let mut actions = vec![view.action("Open in Browser", "open", page)];
    actions.extend(file_of(version).map(|file| view.action("Download File", "open", file)));
    actions.push(view.action("Copy URL to Clipboard", "copy", page));
    actions
}

/// Every word has to appear somewhere. The search field still holds the words that found the
/// project, so its name counts as well.
fn matches(version: &Value, project: &str, query: &str) -> bool {
    let words = |key: &str| shared::list(&version[key]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
    let text = format!(
        "{project} {} {} {} {} {}",
        ui::text(version, "name"),
        ui::text(version, "version_number"),
        ui::text(version, "version_type"),
        words("game_versions"),
        words("loaders"),
    )
    .to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

async fn versions(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (slug, kind, name) = (ui::text(screen, "slug"), ui::text(screen, "type"), ui::text(screen, "name"));
    let data = api(&format!("{API}/project/{slug}/version?include_changelog=false"), fresh).await?;
    let all = shared::list(&data);
    let present: Vec<(String, String)> = LOADERS
        .iter()
        .filter(|(key, _)| all.iter().any(|version| shared::list(&version["loaders"]).iter().any(|l| l == key)))
        .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
        .collect();
    let wanted = ui::text(screen, "loader");
    let chosen = present.iter().find(|(key, _)| key == wanted);
    let fits = |version: &Value| chosen.is_none_or(|(key, _)| shared::list(&version["loaders"]).iter().any(|l| l == key));

    let mut view = ui::View::default();
    let mut options = vec![("all-loaders".to_owned(), "Show All".to_owned())];
    options.extend(present.iter().cloned());
    let selected = chosen.map_or("all-loaders", |(key, _)| key.as_str());
    let dropdown = shared::choice(&mut view, "Filter by platform", selected, "loader", None, &options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let project = format!("{name} {slug}");
    let found: Vec<&Value> = all
        .iter()
        .filter(|version| !shared::id(&version["id"]).is_empty() && fits(version) && matches(version, &project, ui::text(screen, "q")))
        .collect();
    if found.is_empty() {
        let text = "No version fits this search and platform.";
        return Ok(shared::notice(state, view, "No versions found", text, &[refresh], Some(dropdown)));
    }
    let shown = 100 * shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 20) as usize;
    let rows = found
        .iter()
        .take(shown)
        .map(|version| {
            let id = shared::id(&version["id"]);
            let title = shared::first(&[shared::show(&version["name"]), shared::show(&version["version_number"]), id.clone()]);
            let page = format!("{}/version/{id}", page_of(kind, slug));
            let mut actions = vec![view.action("View Details", "push", json!({"v": "version", "id": id, "slug": slug, "type": kind, "name": title}))];
            actions.extend(version_actions(&mut view, version, &page));
            actions.push(refresh.clone());
            let released = match when(&version["date_published"]) {
                text if text.is_empty() => text,
                text => format!("Released {text}"),
            };
            let channel = match ui::text(version, "version_type") {
                "release" => String::new(),
                other => shared::capital(&ui::clean_line(other, 40)),
            };
            shared::row(&id, &title, &released, "", &[channel], &actions)
        })
        .collect();
    let heading = format!("{}: {}", chosen.map_or("All", |(_, name)| name.as_str()), shared::count(found.len(), "version"));
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search versions", "searchBarAccessory": dropdown, "actionIds": [refresh],
            "pagination": {"hasMore": found.len() > shown, "pageSize": 100}}),
        vec![ui::section(&heading, rows)],
    );
    Ok(shared::finish(state, view, &format!("Versions of {name}"), root))
}

async fn version(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let id = ui::text(screen, "id");
    let data = api(&format!("{API}/version/{id}"), fresh).await?;
    let mut view = ui::View::default();
    let page = format!("{}/version/{id}", page_of(ui::text(screen, "type"), ui::text(screen, "slug")));
    let mut actions = version_actions(&mut view, &data, &page);
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Release Channel", shared::capital(&shared::show(&data["version_type"]))),
            ("Version Number", shared::show(&data["version_number"])),
        ],
    );
    rows.push(shared::separator("Detail"));
    rows.extend(loader_tags("Detail", &data["loaders"]));
    let games: Vec<(String, &str)> = shared::list(&data["game_versions"]).iter().take(100).map(|v| (shared::show(v), "secondaryText")).collect();
    rows.extend(shared::tags("Detail", "Game Versions", &games));
    rows.push(shared::separator("Detail"));
    rows.extend(shared::labels(
        "Detail",
        &[
            ("Downloads", number(&data["downloads"])),
            ("Published", data["date_published"].as_str().and_then(shared::utc).map(shared::local_moment).unwrap_or_default()),
        ],
    ));
    let log = shared::html_to_markdown(&ui::bounded(ui::text(&data, "changelog"), 200_000));
    let log = if log.is_empty() { "No changelog was given.".into() } else { log };
    let root = shared::detail(&format!("# Changelog\n\n{log}"), &actions, rows);
    Ok(shared::finish(state, view, ui::text(screen, "name"), root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"v": "search", "q": "", "type": "mod", "sort": "relevance"});
    if op == "extension:run-command" {
        root["type"] = json!(shared::remembered(ctx, "type").await);
    }
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "project" => project(state, &screen, fresh).await,
        "versions" => versions(state, &screen, fresh).await,
        "version" => version(state, &screen, fresh).await,
        _ => search(state, &screen, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load Modrinth", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_become_ranges() {
        let versions = json!(["1.16.3", "1.16.5", "1.16.4", "1.17", "1.18", "1.18.1", "1.18.3", "26.1", "26.2-rc-1", "24w14a", "", 7, "1.18.4294967295"]);
        assert_eq!(ranges(&versions), ["26.1", "1.18.4294967295", "1.18.3", "1.18-1.18.1", "1.17", "1.16.3-1.16.5"]);
        assert_eq!(newest(&json!(["1.9", "1.21.11", "1.21.2", "x"])), "1.21.11");
        assert_eq!((newest(&json!([])), ranges(&Value::Null).len()), (String::new(), 0));
    }

    #[test]
    fn words_of_the_project_search_do_not_hide_versions() {
        let version = json!({"name": "0.9 for Fabric", "version_number": "mc26-0.9", "loaders": ["fabric"], "game_versions": ["26.4"]});
        for (query, expected) in [("", true), ("sodium", true), ("Sodium 26.4 FABRIC", true), ("sodium forge", false)] {
            assert_eq!(matches(&version, "Sodium", query), expected, "{query}");
        }
    }

    #[test]
    fn the_primary_file_is_downloaded() {
        let version = json!({"files": [{"url": "https://cdn.modrinth.com/a"}, {"url": "https://cdn.modrinth.com/b", "primary": true}]});
        assert_eq!(file_of(&version).as_deref(), Some("https://cdn.modrinth.com/b"));
        assert_eq!(file_of(&json!({"files": [{"url": "javascript:1"}]})), None);
    }
}
