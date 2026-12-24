//! shadcn/ui: docs links, components, examples and community registries.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://ui.shadcn.com";
const LINKS: &str = "https://ui.shadcn.com/llms.txt";
const REGISTRIES: &str = "https://ui.shadcn.com/r/registries.json";
const CONTENTS: &str = "https://api.github.com/repos/shadcn-ui/ui/contents/apps/v4";
const RAW_COMPONENTS: &str = "https://raw.githubusercontent.com/shadcn-ui/ui/main/apps/v4/content/docs/components/radix";
const TREE: &str = "https://github.com/shadcn-ui/ui/tree/main/apps/v4/app/(app)/examples";
/// Registries that serve several looks put this in their address.
const STYLE: &str = "new-york";
const MAX_ITEMS: usize = 5000;

/// Names end up in a command the user pastes into a terminal, so nothing else may pass.
fn is_plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./@".contains(&b))
}

fn install_actions(view: &mut ui::View, name: &str) -> Vec<String> {
    if !is_plain(name) {
        return vec![];
    }
    [
        ("npm", "npx shadcn@latest"),
        ("pnpm", "pnpm dlx shadcn@latest"),
        ("Yarn", "yarn shadcn@latest"),
        ("Bun", "bunx --bun shadcn@latest"),
    ]
    .iter()
    .map(|(tool, run)| view.action(&format!("Copy Add Component [{tool}]"), "copy", format!("{run} add {name}")))
    .collect()
}

// --- Sources ---------------------------------------------------------------------------------

/// Reads "- [Title](address): text" lines below "## Section" and "### Part" headings.
fn links(source: &str) -> Vec<Value> {
    let (mut section, mut part) = (String::new(), String::new());
    let mut out = vec![];
    for line in source.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("### ") {
            part = ui::clean_line(name, 100);
        } else if let Some(name) = line.strip_prefix("## ") {
            section = ui::clean_line(name, 100);
            part.clear();
        } else if let Some((title, rest)) = line.strip_prefix("- [").and_then(|l| l.split_once("](")) {
            let Some((address, about)) = rest.split_once(')') else { continue };
            let Some(url) = web::safe_link(address) else { continue };
            let heading = if part.is_empty() { section.clone() } else { format!("{section}: {part}") };
            out.push(json!({
                "title": ui::clean_line(title, 200),
                "subtitle": ui::clean_line(about.trim_start_matches(':'), 300),
                "section": heading,
                "url": url,
            }));
        }
    }
    out
}

fn components(folder: &Value) -> Vec<Value> {
    docs::list(folder)
        .iter()
        .filter(|file| file["type"] == "file")
        .filter_map(|file| ui::text(file, "name").strip_suffix(".mdx"))
        .filter(|name| is_plain(name))
        .map(|name| {
            json!({"title": docs::title_case(name), "name": name, "url": format!("{SITE}/docs/components/radix/{name}")})
        })
        .collect()
}

fn examples(folder: &Value) -> Vec<Value> {
    docs::list(folder)
        .iter()
        .filter(|file| file["type"] == "dir")
        .map(|file| ui::text(file, "name"))
        // Folders like "(group)" or "[slug]" are routing helpers without an address.
        .filter(|name| is_plain(name) && !name.starts_with('_'))
        .map(|name| {
            json!({
                "title": docs::title_case(name),
                "url": format!("{SITE}/examples/{name}"),
                "code": format!("{TREE}/{name}"),
            })
        })
        .collect()
}

fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    matches!(url.scheme(), "https" | "http").then(|| url.origin().ascii_serialization())
}

/// The feed is a list today and was an object keyed by name before.
fn registries(feed: &Value) -> Vec<Value> {
    let rows: Vec<(&str, &Value)> = match feed {
        Value::Array(rows) => rows.iter().map(|row| ("", row)).collect(),
        Value::Object(rows) => rows.iter().map(|(name, row)| (name.as_str(), row)).collect(),
        _ => vec![],
    };
    rows.into_iter()
        .filter_map(|(key, row)| {
            let url = ui::text(row, "url");
            let site = origin(url)?;
            let name = Some(ui::text(row, "name")).filter(|n| !n.is_empty()).unwrap_or(key);
            (!name.is_empty()).then(|| {
                json!({
                    "title": ui::clean_line(name, 200),
                    "subtitle": ui::clean_line(ui::text(row, "description"), 200),
                    "keywords": url,
                    "url": url,
                    "site": web::safe_link(ui::text(row, "homepage")).unwrap_or(site),
                })
            })
        })
        .collect()
}

/// Where a registry lists its items. Plain http addresses are upgraded.
fn listing_url(template: &str) -> String {
    let url = template.replace("{name}", "registry").replace("{style}", STYLE);
    match url.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => url,
    }
}

fn joined(value: &Value) -> String {
    let names: Vec<&str> = docs::list(value).iter().filter_map(Value::as_str).take(60).collect();
    ui::clean_line(&names.join(", "), 1500)
}

fn registry_items(index: &Value) -> Vec<Value> {
    let rows = if index.is_array() { index } else { &index["items"] };
    docs::list(rows)
        .iter()
        .filter_map(|item| {
            let name = Some(ui::text(item, "name")).filter(|n| !n.is_empty())?;
            let title = Some(ui::text(item, "title")).filter(|t| !t.is_empty()).unwrap_or(name);
            Some(json!({
                "title": ui::clean_line(title, 200),
                "name": ui::clean_line(name, 200),
                "keywords": format!("{} {}", ui::clean_line(name, 200), ui::text(item, "type")),
                "type": ui::clean_line(ui::text(item, "type"), 60),
                "text": ui::bounded(ui::text(item, "description"), 1000),
                "packages": joined(&item["dependencies"]),
                "items": joined(&item["registryDependencies"]),
            }))
        })
        .take(MAX_ITEMS)
        .collect()
}

async fn source(command: &str) -> Result<Vec<Value>, String> {
    let rows = match command {
        "search-documentation" => links(&docs::get(LINKS, 2 * 1024 * 1024).await?),
        "search-components" => {
            components(&docs::get_json(&format!("{CONTENTS}/content/docs/components/radix"), web::JSON_LIMIT).await?)
        }
        "search-examples" => {
            examples(&docs::get_json(&format!("{CONTENTS}/app/(app)/examples"), web::JSON_LIMIT).await?)
        }
        _ => registries(&docs::get_json(REGISTRIES, 8 * 1024 * 1024).await?),
    };
    if rows.is_empty() {
        return Err("shadcn/ui has moved this list, so nothing was found".into());
    }
    Ok(rows)
}

// --- Screens ---------------------------------------------------------------------------------

async fn show_component(state: &mut Value, component: &Value) -> Value {
    let (title, name) = (ui::text(component, "title"), ui::text(component, "name"));
    let mut view = ui::View::default();
    let mut actions = view.link_actions("Open in Browser", "Copy URL", ui::text(component, "url"));
    actions.extend(install_actions(&mut view, name));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut metadata = vec![];
    let text = match docs::get(&format!("{RAW_COMPONENTS}/{name}.mdx"), 1024 * 1024).await {
        Ok(page) => {
            actions.push(refresh);
            let (header, _) = docs::front_matter(&page);
            for (key, label) in [("links.doc", "Documentation"), ("links.api", "API Reference")] {
                if let Some(link) = header.get(key).and_then(|link| web::safe_link(link)) {
                    let host = url::Url::parse(&link).ok().and_then(|u| u.host_str().map(str::to_owned));
                    metadata.push(ui::node(
                        "Detail.Metadata.Link",
                        json!({"title": label, "text": host.unwrap_or_default(), "target": link}),
                        vec![],
                    ));
                }
            }
            format!(
                "# {}\n\n{}\n\n```bash\nnpx shadcn@latest add {name}\n```",
                ui::escape_markdown(header.get("title").map_or(title, String::as_str)),
                ui::escape_markdown(header.get("description").map_or("No description", String::as_str)),
            )
        }
        Err(reason) => {
            actions.insert(0, refresh);
            docs::failure_text("Could not load this component", &reason)
        }
    };
    docs::show_page(view, state, title, &text, actions, metadata)
}

fn colour(kind: &str) -> &'static str {
    match kind.trim_start_matches("registry:") {
        "component" => "green",
        "lib" | "style" => "purple",
        "hook" => "yellow",
        "block" | "ui" => "blue",
        "page" | "theme" => "orange",
        _ => "secondarytext",
    }
}

fn item_detail(item: &Value) -> Value {
    let label = |title: &str, key: &str| {
        let text = ui::text(item, key);
        (!text.is_empty())
            .then(|| ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]))
    };
    let kind = ui::text(item, "type");
    let tag = (!kind.is_empty()).then(|| {
        let tag = ui::node(
            "List.Item.Detail.Metadata.TagList.Item",
            json!({"text": kind, "color": colour(kind)}),
            vec![],
        );
        ui::node("List.Item.Detail.Metadata.TagList", json!({"title": "Type"}), vec![tag])
    });
    let rows: Vec<Value> = [tag, label("Dependencies", "packages"), label("Registry Dependencies", "items")]
        .into_iter()
        .flatten()
        .collect();
    let text = format!(
        "# {}\n\n{}",
        ui::escape_markdown(ui::text(item, "title")),
        ui::escape_markdown(ui::text(item, "text"))
    );
    let mut detail = ui::node("List.Item.Detail", json!({"markdown": text}), vec![]);
    if !rows.is_empty() {
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    }
    detail
}

/// The items stay in the session; they belong to someone else's server and change often.
async fn show_registry(state: &mut Value, force: bool) -> Value {
    let registry = state["screen"].clone();
    let name = ui::text(&registry, "title");
    let placeholder = format!("Search components in {name}");
    let view = ui::View::default();
    let listing = Listing {
        title: name,
        placeholder: &placeholder,
        nothing: "This registry has no items",
        detail: true,
        back: true,
        ..Listing::default()
    };
    if force || !state["items"].is_array() {
        match docs::get_json(&listing_url(ui::text(&registry, "url")), 16 * 1024 * 1024).await {
            Ok(index) => state["items"] = registry_items(&index).into(),
            Err(reason) => return docs::show_failure(view, state, listing, &reason, ui::text(&registry, "site")),
        }
    }
    let items = state["items"].take();
    let mut number = 0;
    let reply = docs::show_list(view, state, listing, docs::list(&items), |view, item| {
        number += 1;
        let mut actions = install_actions(view, &format!("{name}/{}", ui::text(item, "name")));
        actions.push(view.action("Visit Website", "open", ui::text(&registry, "site")));
        // A registry may repeat a name, and row ids must differ.
        let id = format!("{number}:{}", ui::text(item, "name"));
        let mut row = ui::list_item(&id, ui::text(item, "title"), "", None, actions);
        row["children"] = json!([item_detail(item)]);
        row
    });
    state["items"] = items;
    reply
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value, force: bool) -> Value {
    let screen = state["screen"].clone();
    if screen["page"] == true {
        return show_component(state, &screen).await;
    }
    if screen.is_object() {
        return show_registry(state, force).await;
    }
    let (title, placeholder, store, link) = match command {
        "search-documentation" => ("Search Documentation", "Search docs", "documentation", "https://ui.shadcn.com/docs"),
        "search-components" => {
            ("Search Components", "Search components", "components", "https://ui.shadcn.com/docs/components")
        }
        "search-examples" => ("Search Examples", "Search examples", "examples", "https://ui.shadcn.com/examples"),
        _ => ("Search Registries", "Search registries", "registries", "https://ui.shadcn.com/docs/directory"),
    };
    let view = ui::View::default();
    let mut listing = Listing { title, placeholder, nothing: "Nothing here yet", ..Listing::default() };
    let loaded = match docs::cached(ctx, store, force, source(command)).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, link),
    };
    listing.warning = loaded.warning;
    docs::show_list(view, state, listing, docs::list(&loaded.data), |view, row| {
        let (title, url) = (ui::text(row, "title"), ui::text(row, "url"));
        match command {
            "search-documentation" => {
                let actions = view.link_actions("Open in Browser", "Copy URL", url);
                ui::list_item(url, title, ui::text(row, "subtitle"), None, actions)
            }
            "search-components" => {
                let mut actions = vec![
                    view.action("Open in Browser", "open", url),
                    view.action("Show Details", "component", row.clone()),
                ];
                actions.extend(install_actions(view, ui::text(row, "name")));
                ui::list_item(url, title, "", None, actions)
            }
            "search-examples" => {
                let actions = vec![
                    view.action("Open in Browser", "open", url),
                    view.action("Open in GitHub", "open", ui::text(row, "code")),
                ];
                ui::list_item(url, title, "", None, actions)
            }
            _ => {
                let actions = vec![
                    view.action("View Components", "registry", row.clone()),
                    view.action("Copy Registry Name", "copy", title),
                    view.action("Copy Registry URL", "copy", url),
                    view.action("Visit Website", "open", ui::text(row, "site")),
                ];
                let id = format!("{title} {url}");
                ui::list_item(&id, title, ui::text(row, "subtitle"), origin(url).as_deref(), actions)
            }
        }
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, mut row) => {
            if verb != "component" && verb != "registry" {
                return Ok(sdk::unchanged());
            }
            row["page"] = (verb == "component").into();
            docs::push(state, row);
            false
        }
    };
    Ok(show(ctx, command, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_keep_their_headings() {
        let rows = links(
            "# x\n## Overview\n- [CLI](https://ui.shadcn.com/docs/cli): Run it.\n## Components\n### Form\n\
             - [Field](https://ui.shadcn.com/docs/field)\n- [Bad](javascript:alert)\n- [Broken](https://a.b\ntext\n## More\n\
             - [Ж🚀](https://ui.shadcn.com/a): Ж",
        );
        let rows: Vec<_> = rows.iter().map(|r| (ui::text(r, "title"), ui::text(r, "section"), ui::text(r, "subtitle"))).collect();
        assert_eq!(rows, [("CLI", "Overview", "Run it."), ("Field", "Components: Form", ""), ("Ж🚀", "More", "Ж")]);
    }

    #[test]
    fn folders_list_only_usable_entries() {
        let folder = json!([
            {"name": "input-otp.mdx", "type": "file"}, {"name": "meta.json", "type": "file"},
            {"name": "x;rm.mdx", "type": "file"}, {"name": "tasks", "type": "dir"},
            {"name": "(group)", "type": "dir"}, {"name": "layout.tsx", "type": "file"},
        ]);
        assert_eq!(components(&folder).len(), 1);
        assert_eq!(components(&folder)[0]["title"], "Input OTP");
        assert_eq!(examples(&folder).len(), 1);
        assert_eq!(examples(&folder)[0]["url"], "https://ui.shadcn.com/examples/tasks");
        assert!(components(&json!({"message": "rate limit"})).is_empty());
    }

    #[test]
    fn registries_are_read_in_both_shapes() {
        let row = json!({"url": "https://a.dev/r/{name}.json", "homepage": "javascript:x"});
        let named = json!({"name": "@b", "url": "http://b.dev/r/{style}/{name}.json", "homepage": "https://b.dev/ui"});
        let old = registries(&json!({"@a": row}));
        assert_eq!((&old[0]["title"], &old[0]["site"]), (&json!("@a"), &json!("https://a.dev")));
        let new = registries(&json!([named, {"name": "@c", "url": "nope"}, 5]));
        assert_eq!((new.len(), &new[0]["site"]), (1, &json!("https://b.dev/ui")));
        assert_eq!(listing_url(ui::text(&new[0], "url")), "https://b.dev/r/new-york/registry.json");
    }

    #[test]
    fn unsafe_names_get_no_install_command() {
        for bad in ["", "-y", "a b", "a;b", "a$(b)", "a`b", "a\nb", "а"] {
            assert!(install_actions(&mut ui::View::default(), bad).is_empty(), "{bad}");
        }
        assert_eq!(install_actions(&mut ui::View::default(), "@magicui/magic-card").len(), 4);
    }

    #[test]
    fn registry_items_accept_missing_fields() {
        let rows = registry_items(&json!({"items": [
            {"name": "a", "type": "registry:ui", "dependencies": ["x", 1, "y"]}, {"title": "no name"}, null]}));
        assert_eq!(rows.len(), 1);
        assert_eq!((&rows[0]["title"], &rows[0]["packages"]), (&json!("a"), &json!("x, y")));
        item_detail(&rows[0]);
        item_detail(&json!({}));
        assert!(registry_items(&json!("x")).is_empty());
    }
}
