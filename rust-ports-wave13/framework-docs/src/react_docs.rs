//! React docs: links from the sidebar files that react.dev itself is built from.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const RAW: &str = "https://raw.githubusercontent.com/reactjs/react.dev/main/src";
const SITE: &str = "https://react.dev";
/// Section order of the list.
const TYPES: [&str; 15] = [
    "hooks",
    "components",
    "APIs",
    "DOM components",
    "DOM APIs",
    "server APIs",
    "server components",
    "legacy",
    "compiler",
    "lint rules",
    "rules of React",
    "developer tools",
    "learn",
    "community",
    "blog",
];

/// What a page is about, from its address and the sidebar heading above it.
fn kind(category: &'static str, path: &str, title: &str, heading: &str) -> &'static str {
    if category != "reference" {
        return category;
    }
    let below = |part: &str| path.starts_with(&format!("/reference/{part}"));
    if heading.starts_with("Legacy") {
        "legacy"
    } else if below("eslint-plugin") {
        "lint rules"
    } else if below("react-compiler") {
        "compiler"
    } else if below("rules") {
        "rules of React"
    } else if below("rsc") {
        "server components"
    } else if below("dev-tools") {
        "developer tools"
    } else if below("react-dom/server") || below("react-dom/static") {
        "server APIs"
    } else if below("react-dom/components") {
        "DOM components"
    } else if below("react-dom/hooks") || title.starts_with("use") || path.ends_with("/hooks") {
        "hooks"
    } else if below("react-dom") {
        "DOM APIs"
    } else if title.starts_with('<') || path.ends_with("/components") {
        "components"
    } else {
        "APIs"
    }
}

/// Collects the pages below `routes`. `heading` is the last heading, which applies to what follows.
fn collect(routes: &Value, category: &'static str, heading: &mut String, depth: u8, out: &mut Vec<Value>) {
    for item in docs::list(routes) {
        if let Some(text) = item["sectionHeader"].as_str() {
            *heading = text.to_owned();
        }
        let title = ui::clean_line(&ui::text(item, "title").replace('`', ""), 200);
        let path = ui::text(item, "path");
        if !title.is_empty() && path.starts_with('/') && item["heading"] != true {
            let kind = kind(category, path, &title, heading);
            let stage = match item["version"].as_str() {
                Some(version) => version,
                None if item["canary"] == true => "canary",
                None => "",
            };
            out.push(json!({
                "title": title, "type": kind, "url": format!("{SITE}{path}"), "stage": stage,
                "section": docs::title_case(kind), "keywords": path,
            }));
        }
        if depth < 8 {
            collect(&item["routes"], category, heading, depth + 1, out);
        }
    }
}

fn arrange(mut pages: Vec<Value>) -> Vec<Value> {
    let mut seen = HashSet::new();
    pages.retain(|page| seen.insert(ui::text(page, "url").to_owned()));
    // Stable, so the sidebar's own order stays inside each section.
    pages.sort_by_key(|page| TYPES.iter().position(|t| page["type"] == *t));
    pages
}

async fn sidebar(file: &str, category: &'static str) -> Result<Vec<Value>, String> {
    let sidebar = docs::get_json(&format!("{RAW}/{file}"), 2 * 1024 * 1024).await?;
    let mut pages = vec![];
    collect(&sidebar["routes"], category, &mut String::new(), 0, &mut pages);
    if pages.is_empty() {
        return Err(format!("The React site has changed, so its {category} pages were not found"));
    }
    Ok(pages)
}

async fn index() -> Result<Vec<Value>, String> {
    let (reference, learn, blog, community) = tokio::join!(
        sidebar("sidebarReference.json", "reference"),
        sidebar("sidebarLearn.json", "learn"),
        sidebar("sidebarBlog.json", "blog"),
        sidebar("sidebarCommunity.json", "community"),
    );
    Ok(arrange([reference?, learn?, blog?, community?].concat()))
}

async fn show(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let view = ui::View::default();
    let mut listing = Listing {
        title: "React Documentation",
        placeholder: "Search React documentation",
        nothing: "No pages",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "pages", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, SITE),
    };
    listing.warning = loaded.warning;
    docs::show_list(view, state, listing, docs::list(&loaded.data), |view, page| {
        let url = ui::text(page, "url");
        let label = [ui::text(page, "stage"), ui::text(page, "type")].join(" ");
        let actions = view.link_actions("Open in Browser", "Copy URL", url);
        ui::list_item(url, ui::text(page, "title"), "", Some(label.trim()), actions)
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => Ok(reply),
        Step::Show(force) => Ok(show(ctx, state, force).await),
        Step::Verb(..) => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_pages_get_a_type_and_no_page_repeats() {
        let routes = json!([
            {"hasSectionHeader": true, "sectionHeader": "react@{{version}}"},
            {"title": "Overview", "path": "/reference/react"},
            {"title": "Hooks", "path": "/reference/react/hooks", "routes": [
                {"title": "`useState`", "path": "/reference/react/useState"}]},
            {"title": "<Suspense>", "path": "/reference/react/Suspense"},
            {"title": "Overview", "path": "/reference/react"},
            {"title": "renderToString", "path": "/reference/react-dom/server/renderToString"},
            {"title": "use-memo", "path": "/reference/eslint-plugin-react-hooks/lints/use-memo"},
            {"title": "No page"},
            {"sectionHeader": "Legacy APIs"},
            {"title": "Children", "path": "/reference/react/Children", "version": "experimental"},
        ]);
        let mut pages = vec![];
        collect(&routes, "reference", &mut String::new(), 0, &mut pages);
        let rows: Vec<_> = arrange(pages)
            .iter()
            .map(|p| (ui::text(p, "title").to_owned(), ui::text(p, "type").to_owned()))
            .collect();
        let rows: Vec<_> = rows.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(
            rows,
            [
                ("Hooks", "hooks"),
                ("useState", "hooks"),
                ("<Suspense>", "components"),
                ("Overview", "APIs"),
                ("renderToString", "server APIs"),
                ("Children", "legacy"),
                ("use-memo", "lint rules"),
            ]
        );
    }

    #[test]
    fn every_type_has_a_place_in_the_order() {
        for (category, path, title, heading) in [
            ("learn", "/learn", "Quick Start", ""),
            ("blog", "/blog/a", "React", ""),
            ("community", "/community", "Team", ""),
            ("reference", "/reference/react-dom/components/form", "<form>", ""),
            ("reference", "/reference/react-dom/client", "Client", ""),
            ("reference", "/reference/react-compiler/configuration", "Configuration", ""),
            ("reference", "/reference/rules", "Overview", ""),
            ("reference", "/reference/rsc/use-client", "'use client'", ""),
            ("reference", "/reference/dev-tools/x", "Tools", ""),
        ] {
            assert!(TYPES.contains(&kind(category, path, title, heading)), "{path}");
        }
        collect(&json!([null, 3, {"routes": "x", "path": 1}]), "learn", &mut String::new(), 0, &mut vec![]);
    }
}
