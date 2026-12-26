//! What Shadcn/Svelte and Shadcn/Vue share: a table of documentation pages, and the list of
//! components from the project's own registry with the commands that add one.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub struct Site {
    pub name: &'static str,
    /// The documentation, without a slash at the end.
    pub docs: &'static str,
    pub registry: &'static str,
    /// The program that adds components.
    pub tool: &'static str,
    /// Headlines, each with the titles and paths of its pages.
    pub pages: &'static [(&'static str, &'static [(&'static str, &'static str)])],
}

/// `alert-dialog` as a title: "Alert Dialog".
fn title(name: &str) -> String {
    let word = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    };
    name.split('-').map(word).collect::<Vec<_>>().join(" ")
}

/// The names of the components in a registry. It also lists blocks, hooks and styles, which have
/// no page among the components.
fn components(registry: &Value) -> Option<Vec<String>> {
    let mut names: Vec<String> = vec![];
    for entry in registry.as_array()?.iter().take(5000) {
        let name = kit::text(entry, "name");
        if entry["type"] == "registry:ui" && kit::plain_name(name) && !names.iter().any(|known| known == name) {
            names.push(name.into());
        }
    }
    Some(names)
}

fn commands(tool: &str, name: &str) -> [(&'static str, String); 4] {
    [
        ("Copy Add Command [npm]", format!("npx {tool}@latest add {name}")),
        ("Copy Add Command [Yarn]", format!("yarn dlx {tool}@latest add {name}")),
        ("Copy Add Command [pnpm]", format!("pnpm dlx {tool}@latest add {name}")),
        ("Copy Add Command [Bun]", format!("bunx --bun {tool}@latest add {name}")),
    ]
}

impl App for Site {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"docs": command == "search-documentation"})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["docs"] != true {
            let registry = kit::fetch(self.registry, self.name).await?;
            screen["names"] = json!(components(&registry).ok_or_else(|| kit::unreadable(self.name))?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["docs"] == true {
            let mut sections = vec![];
            for (headline, pages) in self.pages {
                let mut rows = vec![];
                for (title, path) in *pages {
                    let url = format!("{}/{path}", self.docs);
                    let actions = vec![kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy URL", &url, "URL copied")];
                    rows.push(Row { id: path, title, icon: kit::icon("document", "secondaryText"), actions, ..Row::default() }.build());
                }
                sections.push(ui::section(headline, rows));
            }
            return (format!("{} Documentation", self.name), kit::list(sections, json!({"searchBarPlaceholder": "Search documentation"})));
        }
        let mut rows = vec![];
        for name in kit::array(&screen["names"]).iter().filter_map(Value::as_str) {
            let mut actions = vec![kit::open(view, "Open in Browser", &format!("{}/components/{name}", self.docs))];
            for (label, line) in commands(self.tool, name) {
                actions.push(kit::copy(view, label, &line, "Add command copied"));
            }
            rows.push(Row { id: name, title: &title(name), icon: kit::icon("◧", "secondaryText"), keywords: vec![name.into()], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            rows.push(kit::nothing("No Components", "The registry is empty at the moment.", &[refresh]));
        }
        (format!("{} Components", self.name), kit::list(rows, json!({"searchBarPlaceholder": "Search components"})))
    }
}

pub async fn handle(site: &Site, ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(site, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_components_are_listed_once() {
        let registry = json!([
            {"name": "alert-dialog", "type": "registry:ui"}, {"name": "alert-dialog", "type": "registry:ui"}, {"name": "init", "type": "registry:style"},
            {"name": "x; rm", "type": "registry:ui"}, {"name": 5, "type": "registry:ui"}, 7,
        ]);
        assert_eq!(components(&registry), Some(vec!["alert-dialog".into()]));
        assert_eq!(components(&json!({"error": 1})), None);
    }

    #[test]
    fn names_become_titles() {
        assert_eq!((title("alert-dialog"), title("ёлка--x"), title("")), ("Alert Dialog".into(), "Ёлка  X".into(), String::new()));
    }
}
