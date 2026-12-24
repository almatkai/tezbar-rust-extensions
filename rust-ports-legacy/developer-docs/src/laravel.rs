use crate::{ui, ACTION, RUN};
use serde::{de, Deserialize};
use serde_json::{json, Value};
use std::{collections::HashSet, fmt, sync::OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "laravel-docs";

#[derive(Deserialize)]
struct Page {
    title: String,
    url: String,
}

struct Sections(Vec<(String, Vec<Page>)>);

impl<'de> Deserialize<'de> for Sections {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Sections;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("an ordered Laravel section catalog")
            }

            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Sections, M::Error> {
                let mut sections = Vec::new();
                while let Some(section) = map.next_entry()? {
                    sections.push(section);
                }
                Ok(Sections(sections))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

macro_rules! catalogs {
    ($($version:literal),+) => {
        &[$(($version, include_str!(concat!("../laravel-docs/resources/documentation/", $version, ".json")))),+]
    }
}

const VERSIONS: &[(&str, &str)] = catalogs!(
    "master", "13.x", "12.x", "11.x", "10.x", "9.x", "8.x", "7.x", "6.x", "5.8", "5.7", "5.6",
    "5.5", "5.4", "5.3", "5.2", "5.1", "5.0", "4.2"
);

fn catalog(version: &str) -> Result<&'static Sections, String> {
    static CATALOGS: OnceLock<Vec<(&str, Sections)>> = OnceLock::new();
    CATALOGS
        .get_or_init(|| {
            VERSIONS
                .iter()
                .map(|(name, source)| {
                    (
                        *name,
                        serde_json::from_str(source).expect("pinned Laravel catalog is valid"),
                    )
                })
                .collect()
        })
        .iter()
        .find(|(name, _)| *name == version)
        .map(|(_, sections)| sections)
        .ok_or_else(|| "Unknown Laravel version".into())
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    action: &str,
    data: &Value,
) -> CoreResult {
    if operation == RUN {
        let preferences = sdk::read_store(ctx, STORE).await?;
        let saved = ui::text(&preferences, "version");
        state["version"] = json!(if VERSIONS.iter().any(|(version, _)| *version == saved) {
            saved
        } else {
            VERSIONS[0].0
        });
    }
    if operation == ACTION {
        match action {
            "open" | "copy" => return ui::link_effect(ctx, action, data).await,
            "select" => {
                let version = ui::text(&payload["formValues"], "value");
                catalog(version)?;
                let saved = version.to_owned();
                sdk::update_store(ctx, STORE, move |store| {
                    store["version"] = json!(saved);
                    Ok(())
                })
                .await?;
                state["version"] = json!(version);
            }
            _ => return Err("Unknown Laravel action".into()),
        }
    }
    render(state)
}

fn page_row(view: &mut ui::View, page: &Page, subtitle: &str) -> Option<Value> {
    let url = ui::safe_url(&page.url)?;
    let pinned_target = match url.host_str() {
        Some("laravel.com") => url.path().starts_with("/docs/") || url.path().starts_with("/api/"),
        Some("jetstream.laravel.com") => true,
        Some("github.com") => url.path().starts_with("/laravel/"),
        _ => false,
    };
    if !pinned_target {
        return None;
    }
    let mut row = ui::row(
        url.as_str(),
        &page.title,
        subtitle,
        view.link_actions(url.as_str()),
    );
    row["props"]["icon"] = json!("resources/command-icon.png");
    Some(row)
}

fn relevance(query: &str, section: &str, page: &Page) -> Option<usize> {
    let title = page.title.to_lowercase();
    let path = page
        .url
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if title == query {
        return Some(0);
    }
    let section = section.to_lowercase();
    let mut score = if title.starts_with(query) { 0 } else { 2 };
    for word in query.split_whitespace() {
        score += if title.contains(word) {
            1
        } else if path.contains(word) {
            4
        } else if section.contains(word) {
            8
        } else {
            return None;
        };
    }
    Some(score)
}

fn render(state: &mut Value) -> CoreResult {
    let version = ui::text(state, "version");
    let query = ui::text(state, "query")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let sections = &catalog(version)?.0;
    let mut view = ui::View::default();
    let mut props = ui::search_props("Search Laravel documentation…", &state["query"]);
    props["searchBarAccessory"] = view.dropdown(
        "Select version",
        version,
        VERSIONS.iter().map(|(v, _)| (*v, *v)),
    );
    let mut seen = HashSet::new();
    let mut children = if query.is_empty() {
        sections
            .iter()
            .filter_map(|(section, pages)| {
                let rows: Vec<_> = pages
                    .iter()
                    .filter(|page| seen.insert(&page.url))
                    .filter_map(|page| page_row(&mut view, page, ""))
                    .collect();
                (!rows.is_empty()).then(|| ui::section(section, rows))
            })
            .collect::<Vec<_>>()
    } else {
        let query = &query;
        let mut matches: Vec<_> = sections
            .iter()
            .flat_map(|(section, pages)| {
                pages.iter().filter_map(move |page| {
                    relevance(query, section, page).map(|score| (score, section, page))
                })
            })
            .collect();
        matches.sort_by_key(|(score, _, _)| *score);
        matches
            .into_iter()
            .filter(|(_, _, page)| seen.insert(&page.url))
            .filter_map(|(_, section, page)| page_row(&mut view, page, section))
            .take(11)
            .collect()
    };
    if children.is_empty() {
        children.push(ui::empty(
            "No Documentation Found",
            "Try a page title or section name.",
        ));
    }
    Ok(view.finish(state, "Laravel Docs", ui::node("List", props, children)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pinned_versions_are_bounded_and_have_valid_urls() {
        assert_eq!(VERSIONS.len(), 19);
        for (version, _) in VERSIONS {
            let sections = &catalog(version).unwrap().0;
            let pages: Vec<_> = sections.iter().flat_map(|(_, pages)| pages).collect();
            assert!(
                (10..=120).contains(&pages.len()),
                "{version}: {}",
                pages.len()
            );
            assert!(
                pages
                    .iter()
                    .all(|page| page_row(&mut ui::View::default(), page, "").is_some()),
                "{version}"
            );
        }
    }
}
