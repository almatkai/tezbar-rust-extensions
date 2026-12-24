//! Chakra UI documentation: the page lists come from the menus in the Chakra UI repository.
use crate::{
    docs::{self, Listing, Step},
    literal,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const REPOSITORY: &str = "https://raw.githubusercontent.com/chakra-ui/chakra-ui";
const FILE_LIMIT: usize = 2 * 1024 * 1024;

struct Command {
    title: &'static str,
    placeholder: &'static str,
    /// Name of the menu of version 2.
    menu: &'static str,
    /// Version 3 has these pages too, so the user can choose.
    both: bool,
}

fn command(name: &str) -> Option<Command> {
    let (title, placeholder, menu, both) = match name {
        "get-started" => ("Get Started with Chakra UI", "Search the guides", "getting-started", true),
        "components" => ("Chakra UI Components", "Search components", "components", true),
        "hooks" => ("Chakra UI Hooks", "Search the hooks of version 2", "hooks", false),
        "styled-system" => ("Chakra UI Styled System", "Search the styled system of version 2", "styled-system", false),
        _ => return None,
    };
    Some(Command { title, placeholder, menu, both })
}

fn page(title: &str, section: &str, url: String) -> Value {
    json!({"title": ui::clean_line(&title.replace('`', ""), 200), "section": section, "url": url})
}

/// Version 2: `routes` inside `routes`. The nearest title above a page names its section.
fn old_pages(routes: &Value, section: &str, depth: usize, pages: &mut Vec<Value>) {
    for route in docs::list(routes) {
        let title = ui::text(route, "title");
        if route["routes"].is_array() {
            if depth < 10 {
                old_pages(&route["routes"], if title.is_empty() { section } else { title }, depth + 1, pages);
            }
            continue;
        }
        let path = ui::text(route, "path");
        let url = if path.starts_with('/') { format!("https://v2.chakra-ui.com{path}") } else { path.to_owned() };
        pages.push(page(title, section, url));
    }
}

/// Version 3: each level adds its part to the address of the pages below it.
fn new_pages(items: &Value, section: &str, folder: &str, depth: usize, pages: &mut Vec<Value>) {
    for item in docs::list(items) {
        let (title, part) = (ui::text(item, "title"), ui::text(item, "url"));
        let url = match part {
            "" => folder.to_owned(),
            part if part.starts_with("https://") => part.to_owned(),
            part if part.starts_with('/') => format!("https://chakra-ui.com{part}"),
            part => format!("{folder}/{part}"),
        };
        if item["items"].is_array() {
            if depth < 10 {
                new_pages(&item["items"], title, &url, depth + 1, pages);
            }
        } else if !part.is_empty() {
            pages.push(page(title, section, url));
        }
    }
}

fn new_menu(source: &str, name: &str) -> Vec<Value> {
    let mut pages = vec![];
    let menu = literal::constant(source, "docsLinks").unwrap_or_default();
    if let Some(part) = docs::list(&menu["items"]).iter().find(|part| ui::text(part, "url") == name) {
        new_pages(&part["items"], "", &format!("https://chakra-ui.com/docs/{name}"), 0, &mut pages);
    }
    docs::unique(pages)
}

async fn load(name: &str, menu: &str, old: bool) -> Result<Vec<Value>, String> {
    let pages = if old {
        let source = docs::get_json(&format!("{REPOSITORY}/v2/website/configs/{menu}.sidebar.json"), FILE_LIMIT).await?;
        let mut pages = vec![];
        old_pages(&source["routes"], "Getting Started", 0, &mut pages);
        docs::unique(pages)
    } else {
        new_menu(&docs::get(&format!("{REPOSITORY}/main/apps/www/docs.config.ts"), FILE_LIMIT).await?, name)
    };
    if pages.is_empty() {
        return Err("The menu in the Chakra UI repository could not be read. It may have changed.".into());
    }
    Ok(pages)
}

pub async fn handle(ctx: &ExtensionContext, name: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let command = command(name).ok_or("Unknown command")?;
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "version" => {
            // One choice for all commands, kept for the next time.
            let version = if docs::chosen(payload) == "v2" { "v2" } else { "v3" };
            docs::remember(ctx, "version", version).await?;
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let old = !command.both || docs::remembered(ctx, "version").await == "v2";
    let version = if old { "v2" } else { "v3" };
    let mut view = ui::View::default();
    let choices = [("v3", "Version 3"), ("v2", "Version 2")];
    let mut listing = Listing {
        title: command.title,
        placeholder: command.placeholder,
        nothing: "No pages",
        dropdown: command.both.then(|| view.dropdown("Version", version, "version", choices.into_iter())),
        ..Listing::default()
    };
    let website = if old { "https://v2.chakra-ui.com" } else { "https://chakra-ui.com/docs/get-started/installation" };
    Ok(match docs::cached(ctx, &format!("{name}-{version}"), 1, force, load(name, command.menu, old)).await {
        Ok(loaded) => {
            listing.warning = loaded.warning;
            docs::show_list(view, state, listing, docs::list(&loaded.data), docs::link_row)
        }
        Err(reason) => docs::show_failure(view, state, listing, &reason, website),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(pages: &[Value]) -> Vec<(&str, &str, &str)> {
        pages.iter().map(|p| (ui::text(p, "section"), ui::text(p, "title"), ui::text(p, "url"))).collect()
    }

    #[test]
    fn the_menu_of_version_3_gives_full_addresses() {
        let source = r#"const docsLinks: NavItem = { title: "Docs", url: "docs", items: [
            { title: "Get Started", url: "get-started", items: [
                { title: "Overview", items: [{ title: "CLI", url: "cli" }, { title: "Playground", url: "/playground", external: true }] },
                { title: "AI", url: "ai", items: [{ title: "Skills", url: "skills" }, { title: "Log", url: "https://x.example/log" }] },
            ] },
            { title: "Components", url: "components", items: [{ title: "Layout", items: [{ title: "Box", url: "box" }] }] } ] }"#;
        assert_eq!(
            seen(&new_menu(source, "get-started")),
            [
                ("Overview", "CLI", "https://chakra-ui.com/docs/get-started/cli"),
                ("Overview", "Playground", "https://chakra-ui.com/playground"),
                ("AI", "Skills", "https://chakra-ui.com/docs/get-started/ai/skills"),
                ("AI", "Log", "https://x.example/log"),
            ]
        );
        assert_eq!(seen(&new_menu(source, "components")), [("Layout", "Box", "https://chakra-ui.com/docs/components/box")]);
        assert!(new_menu("const docsLinks = broken(", "components").is_empty());
    }

    #[test]
    fn the_menu_of_version_2_is_flattened() {
        let routes = json!([{"routes": [
            {"title": "Install", "path": "/start"},
            {"title": "The `sx` Prop", "path": "https://x.example/"},
            {"title": "Frameworks", "routes": [{"title": "Vite", "path": "/start/vite"}]},
            {"title": "No path"},
        ]}]);
        let mut pages = vec![];
        old_pages(&routes, "Getting Started", 0, &mut pages);
        assert_eq!(
            seen(&docs::unique(pages)),
            [
                ("Getting Started", "Install", "https://v2.chakra-ui.com/start"),
                ("Getting Started", "The sx Prop", "https://x.example/"),
                ("Frameworks", "Vite", "https://v2.chakra-ui.com/start/vite"),
            ]
        );
    }
}
