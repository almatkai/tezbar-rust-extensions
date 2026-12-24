//! Repology Search: which version of a project each package repository has.
use crate::kit::{self, text, After, App, Fault, Meta, Page, Row, View};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://repology.org/api/v1/project/";
const FIELDS: [&str; 12] = [
    "repo", "subrepo", "srcname", "binname", "visiblename", "version", "origversion", "status", "summary", "licenses",
    "categories", "maintainers",
];

struct Repology;

fn title(package: &Value) -> &str {
    ["visiblename", "binname", "srcname"].into_iter().map(|key| text(package, key)).find(|s| !s.is_empty()).unwrap_or_default()
}

fn web_page(package: &Value) -> String {
    search_page(title(package), text(package, "repo"))
}

fn search_page(query: &str, repo: &str) -> String {
    let mut parameters = vec![("search", query)];
    if !repo.is_empty() {
        parameters.push(("inrepo", repo));
    }
    Url::parse_with_params("https://repology.org/projects/", parameters).map(String::from).unwrap_or_default()
}

/// `MIT AND BSD-3-Clause` names two licenses.
fn licenses(package: &Value) -> Vec<String> {
    kit::strings(&package["licenses"]).iter().flat_map(|l| l.split(" AND ")).map(|l| l.trim().to_owned()).collect()
}

fn colour(status: &str) -> &'static str {
    match status {
        "newest" | "unique" | "devel" => "green",
        "outdated" | "legacy" => "orange",
        _ => "grey",
    }
}

fn actions(package: &Value, view: &mut View) -> Vec<String> {
    vec![
        kit::copy(view, "Copy Package Name", title(package), "Copied the name"),
        view.action("Open in Browser", "open", web_page(package)),
    ]
}

fn sections(packages: &[&Value], view: &mut View) -> Vec<Value> {
    let mut groups: Vec<(&str, Vec<Value>)> = vec![];
    for (index, package) in packages.iter().enumerate() {
        let repo = text(package, "repo");
        let mut ids = vec![view.action("Show Details", "push", json!({"package": package}))];
        ids.extend(actions(package, view));
        ids.push(kit::refresh(view));
        let row = Row {
            id: &format!("{repo}-{index}"),
            title: title(package),
            subtitle: text(package, "summary"),
            icon: kit::icon("Box", colour(text(package, "status"))),
            accessories: vec![kit::note(ui::clean_line(text(package, "version"), 80))],
            actions: ids,
            ..Default::default()
        }
        .build();
        match groups.iter_mut().find(|(name, _)| *name == repo) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((repo, vec![row])),
        }
    }
    groups.into_iter().map(|(repo, rows)| ui::section(repo, rows)).collect()
}

fn details(package: &Value, view: &mut View) -> Page {
    let summary = ui::clean_line(text(package, "summary"), 2000);
    let summary = if summary.is_empty() { "No summary available.".into() } else { ui::escape_markdown(&summary) };
    let name = ui::clean_line(title(package), 300);
    let label = |title: &'static str, key: &str| Meta::Label(title, text(package, key).to_owned());
    let rows = [
        label("Repository", "repo"),
        label("Subrepository", "subrepo"),
        label("Version", "version"),
        label("Original Version", "origversion"),
        label("Status", "status"),
        Meta::Tags("Licenses", licenses(package)),
        Meta::Tags("Categories", kit::strings(&package["categories"])),
        Meta::Tags("Maintainers", kit::strings(&package["maintainers"])),
    ];
    let actions = actions(package, view);
    Page::new(name.clone(), kit::detail(&format!("# {}\n\n{summary}", ui::escape_markdown(&name)), &rows, actions))
}

impl App for Repology {
    // Repology asks clients to send at most one request a second.
    const DEBOUNCE: u64 = 300;

    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": ui::clean_line(text(payload, "searchText"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["package"].is_object() {
            return Ok(());
        }
        let why = text(screen, "why").to_owned();
        if why == "open" {
            screen["repo"] = kit::kept(ctx, "repo").await;
        }
        let shown = if why == "more" { screen["shown"].as_u64().unwrap_or(0) + kit::PAGE } else { kit::PAGE };
        screen["shown"] = json!(shown);
        if matches!(why.as_str(), "open" | "search" | "refresh") {
            let query = text(screen, "query").trim().to_lowercase();
            screen["packages"] = if query.chars().count() < 2 { json!([]) } else { fetch(&query).await? };
        }
        screen["more"] = json!(matching(screen).len() as u64 > shown);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["package"].is_object() {
            return details(&screen["package"], view);
        }
        let query = text(screen, "query").trim();
        let all = matching(screen);
        let shown = screen["shown"].as_u64().unwrap_or(kit::PAGE) as usize;
        let mut rows = sections(&all[..all.len().min(shown)], view);
        if query.chars().count() < 2 {
            rows = vec![ui::empty("List.EmptyView", "Search for a Package", "Type the full name of a project, such as firefox.", &[])];
        } else if rows.is_empty() {
            let ids = [view.action("Search on Repology", "open", search_page(query, "")), kit::refresh(view)];
            let hint = "Repology looks up exact project names here. Its website also finds partial names.";
            rows = vec![ui::empty("List.EmptyView", "No Project With This Name", hint, &ids)];
        }
        let repos = repositories(screen);
        let mut options = vec![("", "All Repositories")];
        options.extend(repos.iter().map(|repo| (*repo, *repo)));
        let dropdown = kit::choice(view, "Repository", "repo", chosen(screen), true, &options);
        let props = json!({
            "searchBarPlaceholder": "Search for a package",
            "searchBarAccessory": dropdown,
            "pagination": {"hasMore": screen["more"], "pageSize": kit::PAGE},
        });
        Page::new("Repology", kit::search_list(rows, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

fn repositories(screen: &Value) -> BTreeSet<&str> {
    kit::array(&screen["packages"]).iter().map(|p| text(p, "repo")).filter(|r| !r.is_empty()).collect()
}

/// The remembered repository counts only for a project that it has.
fn chosen(screen: &Value) -> &str {
    let repo = text(screen, "repo");
    if kit::array(&screen["packages"]).iter().any(|p| text(p, "repo") == repo) { repo } else { "" }
}

fn matching(screen: &Value) -> Vec<&Value> {
    let repo = chosen(screen);
    kit::array(&screen["packages"]).iter().filter(|p| repo.is_empty() || text(p, "repo") == repo).collect()
}

fn slim(package: &Value) -> Value {
    FIELDS.iter().filter(|key| !package[**key].is_null()).map(|key| ((*key).to_owned(), package[*key].clone())).collect::<serde_json::Map<_, _>>().into()
}

async fn fetch(query: &str) -> Result<Value, Fault> {
    let titled = |message: String| Fault::titled("Could Not Reach Repology", message);
    let url = format!("{API}{}", sdk::encode_component(query));
    let data = web::Request::get(url).limit(16 * 1024 * 1024).json().await.map_err(titled)?;
    let packages = data.as_array().ok_or_else(|| titled("Repology sent an unexpected answer".into()))?;
    Ok(packages.iter().filter(|p| !title(p).is_empty()).map(slim).collect())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Repology, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shown_name_falls_back() {
        assert_eq!(title(&json!({"srcname": "s", "binname": "b"})), "b");
        assert_eq!(title(&json!({"srcname": "пакет", "binname": null})), "пакет");
        assert_eq!(title(&json!({})), "");
    }

    #[test]
    fn joined_licenses_are_split() {
        assert_eq!(licenses(&json!({"licenses": ["MIT AND BSD", "GPL-2.0"]})), ["MIT", "BSD", "GPL-2.0"]);
        assert!(licenses(&json!({"licenses": "MIT"})).is_empty());
    }

    #[test]
    fn a_remembered_repository_is_ignored_where_it_has_nothing() {
        let mut screen = json!({"repo": "arch", "packages": [{"repo": "debian_12"}, {"repo": "arch"}]});
        assert_eq!(matching(&screen).len(), 1);
        screen["repo"] = json!("gentoo");
        assert_eq!(matching(&screen).len(), 2);
        screen["packages"] = json!([]);
        assert_eq!(chosen(&screen), "");
    }

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(search_page("a&b c", "x"), "https://repology.org/projects/?search=a%26b+c&inrepo=x");
    }
}
