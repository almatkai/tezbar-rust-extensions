//! Nuxt documentation, components and modules, new files from templates, and running servers.
mod create;
mod docs;
mod servers;

use crate::kit::{self, Panel};
use docs::{Module, Page};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

pub use servers::{clicked, menu};

pub const MENU: &str = "nuxt-dev-server";
const ROWS: usize = 100;
const ALL: &str = "all";

/// A list that searches by itself, or the reason why it is empty. The search field stays in both.
struct Listing {
    title: &'static str,
    hint: &'static str,
    dropdown: Option<Value>,
    rows: Vec<Value>,
}

fn finish(mut view: View, state: &mut Value, listing: Listing) -> Value {
    let mut children: Vec<Value> = listing.dropdown.into_iter().collect();
    if listing.rows.is_empty() {
        let refresh = view.act("Refresh", "refresh", Value::Null);
        children.push(ui::empty("List.EmptyView", "Nothing found", "Try other words.", &[refresh]));
    }
    children.extend(listing.rows);
    let props = json!({"filtering": false, "__hasServerSearch": true, "searchText": ui::text(state, "search"), "searchBarPlaceholder": listing.hint});
    let root = ui::node("List", props, children);
    view.finish(state, listing.title, root)
}

fn failed(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let props = json!({"filtering": false, "__hasServerSearch": true, "searchText": ui::text(state, "search")});
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", "This list cannot be shown", reason, &[refresh])]);
    view.finish(state, title, root)
}

fn matches(search: &str, texts: &[&str]) -> bool {
    let all = texts.join("\n").to_lowercase();
    search.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

// ---------------------------------------------------------------- Pages

fn component_row(view: &mut View, page: &Page, prefix: &str) -> Value {
    let name = page.component(prefix);
    let mut ids = vec![view.act("Open Documentation", "open", page.address.clone())];
    if !page.prose {
        ids.push(view.act("Open Theme Documentation", "open", format!("{}#theme", page.address)));
    }
    let markdown = view.act("Copy Component Markdown", "copy-page", page.markdown.clone());
    view.shortcut(&markdown, ".", false);
    let link = view.act("Copy Markdown Link", "copy", page.markdown.clone());
    view.shortcut(&link, "l", false);
    ids.extend([markdown, link, view.act("Copy Component Name", "copy", name.clone())]);
    ui::list_item(&page.path, &page.title, &page.description, Some(&name), ids)
}

fn page_row(view: &mut View, page: &Page) -> Value {
    let open = view.act("Open Page", "open", page.address.clone());
    let markdown = view.act("Copy Page Markdown", "copy-page", page.markdown.clone());
    view.shortcut(&markdown, ".", false);
    let link = view.act("Copy Markdown Link", "copy", page.markdown.clone());
    view.shortcut(&link, "l", false);
    ui::list_item(&page.path, &page.title, &page.description, None, vec![open, markdown, link])
}

/// Rows in sections that keep the order of their first page.
fn sections(view: &mut View, pages: Vec<&Page>, row: impl Fn(&mut View, &Page) -> Value) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for page in pages {
        let made = row(view, page);
        match groups.iter_mut().find(|(name, _)| *name == page.group) {
            Some((_, rows)) => rows.push(made),
            None => groups.push((page.group.clone(), vec![made])),
        }
    }
    groups.into_iter().map(|(name, rows)| ui::section(&name, rows)).collect()
}

async fn show_components(state: &mut Value) -> CoreResult {
    let title = "Nuxt UI Components";
    let pages = match docs::components().await {
        Ok(pages) => pages,
        Err(reason) => return Ok(failed(state, title, &reason)),
    };
    let prefix = ui::text(&state["preferences"], "prefix").trim().to_owned();
    let search = ui::text(state, "search").to_owned();
    let found: Vec<&Page> = pages.iter().filter(|p| matches(&search, &[&p.title, &p.component(&prefix), &p.path, &p.description])).take(2 * ROWS).collect();
    let mut view = View::default();
    let rows = sections(&mut view, found, |view, page| component_row(view, page, &prefix));
    Ok(finish(view, state, Listing { title, hint: "Search components", dropdown: None, rows }))
}

async fn show_docs(state: &mut Value) -> CoreResult {
    let title = "Nuxt Documentation";
    let pages = match docs::pages().await {
        Ok(pages) => pages,
        Err(reason) => return Ok(failed(state, title, &reason)),
    };
    let search = ui::text(state, "search").to_owned();
    let found: Vec<&Page> = pages.iter().filter(|p| matches(&search, &[&p.title, &p.group, &p.path, &p.description])).take(3 * ROWS).collect();
    let mut view = View::default();
    let rows = sections(&mut view, found, page_row);
    Ok(finish(view, state, Listing { title, hint: "Search pages", dropdown: None, rows }))
}

fn module_row(view: &mut View, module: &Module) -> Value {
    let mut ids = vec![view.act("Copy Install Command", "copy", format!("npx nuxt module add {}", module.name))];
    for (title, address) in [("Open GitHub", &module.github), ("Open Website", &module.website)] {
        if let Some(address) = address {
            ids.push(view.act(title, "open", address.clone()));
        }
    }
    for (title, command) in [("Copy pnpm Command", "pnpm add"), ("Copy npm Command", "npm install"), ("Copy Yarn Command", "yarn add"), ("Copy Bun Command", "bun add")] {
        ids.push(view.act(title, "copy", format!("{command} {}", module.npm)));
    }
    let mut row = ui::list_item(&module.name, &module.name, &module.description, Some(&module.category), ids);
    row["props"]["icon"] = json!({"source": module.icon.as_deref().unwrap_or("raycast-box"), "fallback": "raycast-box"});
    row
}

async fn show_modules(state: &mut Value) -> CoreResult {
    let title = "Nuxt Modules";
    let modules = match docs::modules().await {
        Ok(modules) => modules,
        Err(reason) => return Ok(failed(state, title, &reason)),
    };
    let mut categories: Vec<&str> = modules.iter().map(|module| module.category.as_str()).filter(|name| !name.is_empty()).collect();
    categories.sort_unstable();
    categories.dedup();
    let chosen = categories.iter().find(|name| **name == ui::text(state, "category")).map_or(ALL, |name| name).to_owned();
    let search = ui::text(state, "search").to_owned();
    let found: Vec<&Module> = modules
        .iter()
        .filter(|m| (chosen == ALL || m.category == chosen) && matches(&search, &[&m.name, &m.npm, &m.description]))
        .collect();
    let mut view = View::default();
    let options: Vec<(String, String)> = [(ALL, "All Categories")].into_iter().chain(categories.into_iter().map(|c| (c, c))).map(|(a, b)| (a.into(), b.into())).collect();
    let dropdown = Some(kit::dropdown(&mut view, "Category", &chosen, "category", &options));
    let rows: Vec<Value> = found.iter().take(ROWS).map(|module| module_row(&mut view, module)).collect();
    let heading = if found.len() > ROWS { format!("First {ROWS} of {} modules", found.len()) } else { "Modules".into() };
    let rows = if rows.is_empty() { rows } else { vec![ui::section(&heading, rows)] };
    Ok(finish(view, state, Listing { title, hint: "Search modules", dropdown, rows }))
}

/// The text selected in the app behind Tezbar, if there is one.
async fn selection(ctx: &ExtensionContext) -> String {
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_err() {
        return String::new();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
    reply.as_str().unwrap_or_else(|| ui::text(&reply, "text")).trim().to_owned()
}

async fn open_theme(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let typed = kit::argument(payload, "componentName");
    let from_selection = typed.is_empty();
    let name = if from_selection { selection(ctx).await } else { typed };
    let prefix = kit::preference(payload, "prefix");
    let result = async {
        if name.is_empty() {
            return Err("Type the name of a component, or select one in another app first".to_owned());
        }
        let pages = docs::components().await?;
        docs::theme(&pages, &name, &prefix).ok_or_else(|| format!("Nuxt UI has no component named {}", kit::clip(&ui::clean_line(&name, 200), 60)))
    };
    match result.await {
        Ok(address) => {
            ui::open_url(ctx, &address).await?;
            Ok(sdk::no_view("Opened the theme documentation"))
        }
        Err(reason) => {
            if from_selection {
                let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
            }
            Err(reason)
        }
    }
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    match command {
        "search-components" => show_components(state).await,
        "search-modules" => show_modules(state).await,
        "search-nuxt-docs" => show_docs(state).await,
        _ => create::form(ctx, state).await,
    }
}

async fn copy_page(ctx: &ExtensionContext, address: &str) -> CoreResult {
    let page = web::Request::get(address).follow().send().await?.success()?;
    let text = page.text();
    // An error page of the site is HTML.
    if text.trim().is_empty() || text.trim_start().starts_with('<') {
        return Err("This page has no Markdown version".into());
    }
    ui::copy_text(ctx, &text, "Markdown copied").await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "search-component-theme" {
        return if op == "extension:run-command" { open_theme(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        "extension:run-command" => {
            *state = json!({"preferences": payload["preferences"], "search": ui::text(payload, "searchText"), "context": payload["launchContext"]});
            show(ctx, command, state).await
        }
        "extension:search-text-changed" if command != "quick-create" => {
            state["search"] = json!(ui::text(payload, "searchText"));
            show(ctx, command, state).await
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
            if let Some(result) = kit::common(ctx, &verb, &data).await {
                return result;
            }
            match verb.as_str() {
                "copy-page" => return copy_page(ctx, data.as_str().unwrap_or_default()).await,
                "create" => return create::submit(state, payload).await,
                "open-file" | "show-file" => return create::open(ctx, &verb, &data).await,
                "category" => state["category"] = json!(kit::field(payload, "value")),
                "refresh" => docs::forget(),
                _ => {}
            }
            show(ctx, command, state).await
        }
        _ => Ok(sdk::unchanged()),
    }
}
