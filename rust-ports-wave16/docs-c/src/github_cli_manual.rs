//! GitHub CLI manual: every `gh` command, from the menu of cli.github.com.
use crate::{
    docs::{self, Listing, Step},
    html, menu,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MANUAL: &str = "https://cli.github.com/manual/";

/// "gh_repo_set-default" is the page of `gh repo set-default`.
fn entry(link: &Value) -> Option<Value> {
    let url = ui::text(link, "url");
    let name = url.strip_prefix(MANUAL)?.trim_end_matches('/');
    if name.is_empty() {
        return Some(json!({"title": link["title"], "url": url, "section": "Getting Started"}));
    }
    let command = name.replace('_', " ");
    let group = command.split(' ').nth(1).unwrap_or("gh");
    let known = command == "gh" || command.starts_with("gh ");
    known.then(|| json!({"title": command, "url": url, "section": group, "command": command}))
}

fn commands(page: &str) -> Vec<Value> {
    let nav = html::inner(page, |tag| tag.has_class("docs-nav")).unwrap_or_default();
    menu::links(nav, MANUAL, |_| false, |_| true).iter().filter_map(entry).collect()
}

async fn load() -> Result<Vec<Value>, String> {
    let found = commands(&docs::get(MANUAL, 4 * 1024 * 1024).await?);
    if found.is_empty() {
        return Err("The menu of the GitHub CLI manual has changed and could not be read".into());
    }
    Ok(found)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let mut listing = Listing {
        title: "GitHub CLI Manual",
        placeholder: "Search the GitHub CLI manual",
        nothing: "No commands",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "commands", force, load()).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(ui::View::default(), state, listing, &reason, MANUAL)),
    };
    listing.warning = loaded.warning;
    Ok(docs::show_list(ui::View::default(), state, listing, docs::list(&loaded.data), |view, entry| {
        let mut item = docs::link_row(view, entry, None);
        if let (Some(command), Some(ids)) = (entry["command"].as_str(), item["props"]["actionIds"].as_array_mut()) {
            ids.push(view.action("Copy Command", "copy", command).into());
        }
        item
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_becomes_commands() {
        let page = "<a href=/manual/gh_no>no</a><nav class=\"docs-nav d-none\"><h5><a href=\"/manual/\">Getting started</a\n></h5>\
            <a href=\"/manual/gh\">gh</a><h5><a href=\"/manual/gh_agent-task\">agent-task</a></h5>\
            <a href=\"/manual/gh_agent-task_list\">list</a><a href=/other>x</a><a href=/manual/ghost>x</a></nav>";
        let found = commands(page);
        let short: Vec<_> = found.iter().map(|e| (ui::text(e, "section"), ui::text(e, "title"))).collect();
        let expected = [
            ("Getting Started", "Getting started"),
            ("gh", "gh"),
            ("agent-task", "gh agent-task"),
            ("agent-task", "gh agent-task list"),
        ];
        assert_eq!(short, expected);
        assert_eq!(found[3]["url"], "https://cli.github.com/manual/gh_agent-task_list");
        assert!(commands("<nav>").is_empty());
    }
}
