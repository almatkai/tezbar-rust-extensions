//! Grok Build documentation: the pages come from the index that the documentation publishes itself.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const INDEX: &str = "https://docs.grok.com/llms.txt";
const HOME: &str = "https://docs.grok.com/build";

/// The pages about Grok Build in the index, which is a Markdown list of links.
fn pages(index: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for line in index.lines() {
        let Some((name, rest)) = line.trim().strip_prefix("- [").and_then(|line| line.split_once("](")) else { continue };
        let Some((address, _)) = rest.split_once(')') else { continue };
        let address = address.strip_suffix(".md").unwrap_or(address);
        if address != HOME && !address.strip_prefix(HOME).is_some_and(|path| path.starts_with('/')) {
            continue;
        }
        let Some(url) = web::safe_link(address) else { continue };
        // The names look like "Group — Topic — Page".
        let (group, title) = name.split_once(" — ").unwrap_or(("", name));
        if !found.iter().any(|page| text(page, "url") == url) {
            found.push(json!({"title": ui::clean_line(title, 200), "group": ui::clean_line(group, 100), "url": url}));
        }
    }
    found
}

struct Docs;

impl App for Docs {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["searching"] == true && !kit::array(&screen["pages"]).is_empty() {
            return Ok(());
        }
        let reply = kit::read(|| Request::get(INDEX).follow().limit(8 * 1024 * 1024)).await?.success()?;
        let found = pages(&reply.text());
        if found.is_empty() {
            return Err(Fault::titled("No Pages Found", "The index of the documentation has changed or is empty. Try again later."));
        }
        screen["pages"] = json!(found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query").trim();
        let mut rows: Vec<Value> = kit::array(&screen["pages"])
            .iter()
            .filter(|page| kit::matches(query, &[text(page, "title"), text(page, "group")]))
            .take(kit::ROWS)
            .map(|page| {
                let url = text(page, "url");
                let actions = vec![view.action("Open Page", "open", url), kit::copy(view, "Copy Link", url, "Copied link"), kit::refresh(view)];
                Row { id: url, title: text(page, "title"), subtitle: text(page, "group"), icon: kit::icon("document", "secondary"), actions, ..Row::default() }.build()
            })
            .collect();
        if !query.is_empty() {
            let url = kit::address(HOME, &[("q", query)]);
            let actions = vec![view.action("Search in Browser", "open", url)];
            rows.push(Row { id: "search", title: &format!("Search the documentation for “{query}”"), icon: kit::icon("magnifyingglass", "blue"), actions, ..Row::default() }.build());
        }
        let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search the Grok Build documentation"});
        Page::new("Grok Build Documentation", kit::list(rows, props))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:load-more" {
        return Ok(sdk::unchanged());
    }
    kit::serve(&Docs, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_about_the_editor_are_taken() {
        let index = "# Docs\n- [Start — Overview](https://docs.grok.com/build.md): text\n- [API](https://docs.grok.com/overview.md)\n\
            - [Rules — Мои правила](https://docs.grok.com/build/rules.md)\n- [Rules — Again](https://docs.grok.com/build/rules.md)\n\
            - [Other](https://docs.grok.com/builder.md)\n- [broken](https://docs.grok.com/build/x\n- [Bad](javascript:alert(1))\n";
        let found = pages(index);
        let shown: Vec<_> = found.iter().map(|page| (text(page, "group"), text(page, "title"), text(page, "url"))).collect();
        assert_eq!(shown, [("Start", "Overview", "https://docs.grok.com/build"), ("Rules", "Мои правила", "https://docs.grok.com/build/rules")]);
        assert!(pages("").is_empty());
    }
}
