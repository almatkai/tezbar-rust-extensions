//! Linux commands: the public index and pages of the linux-command project, which are in Chinese.
use crate::{
    docs::{self, Listing, Step},
    markdown,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const INDEX: &str = "https://unpkg.com/linux-command/dist/data.json";
const PAGES: &str = "https://unpkg.com/linux-command/command/";
const WEBSITE: &str = "https://jaywcjlove.github.io/linux-command/c/";
const FILE_LIMIT: usize = 4 * 1024 * 1024;

/// The address of a page. Command names can hold any character.
fn address(folder: &str, name: &str, kind: &str) -> Option<String> {
    let mut url = Url::parse(folder).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(&format!("{name}.{kind}"));
    Some(url.into())
}

fn commands(index: &Value) -> Vec<Value> {
    let Some(index) = index.as_object() else { return vec![] };
    let row = |(key, item): (&String, &Value)| {
        let name = Some(ui::text(item, "n")).filter(|name| !name.is_empty()).unwrap_or(key);
        // The path is "/name"; the page is named after it.
        let file = Some(ui::text(item, "p").trim_matches('/')).filter(|file| !file.is_empty()).unwrap_or(name);
        Some(json!({
            "title": ui::clean_line(name, 200),
            "subtitle": ui::clean_line(ui::text(item, "d"), 300),
            "file": file,
            "url": address(WEBSITE, file, "html")?,
        }))
    };
    docs::unique(index.iter().filter_map(row).collect())
}

async fn load() -> Result<Vec<Value>, String> {
    let commands = commands(&docs::get_json(INDEX, FILE_LIMIT).await?);
    if commands.is_empty() {
        return Err("The command index is empty. The project may have changed.".into());
    }
    Ok(commands)
}

async fn show_command(state: &mut Value, force: bool) -> Value {
    let title = ui::text(&state["screen"], "title").to_owned();
    let file = ui::text(&state["screen"], "file").to_owned();
    let website = ui::text(&state["screen"], "url").to_owned();
    let mut view = ui::View::default();
    let text = match address(PAGES, &file, "md") {
        Some(url) => docs::page(&url, FILE_LIMIT, force).await,
        None => Err("This command has no page".into()),
    };
    let mut actions = view.link_actions("Open in Browser", "Copy Detail URL", &website);
    let markdown = match text {
        Ok(text) => markdown::clean(&ui::bounded(&text, 400_000), &web::safe_link),
        Err(reason) => {
            actions.insert(0, view.action("Refresh", "refresh", Value::Null));
            docs::failure_text(&title, &reason)
        }
    };
    docs::show_page(view, state, &title, &markdown, actions)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) if verb == "details" => {
            docs::push(state, data);
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    if state["screen"]["page"] == true {
        return Ok(show_command(state, force).await);
    }
    let view = ui::View::default();
    let mut listing =
        Listing { title: "Linux Commands", placeholder: "Search Linux commands", nothing: "No commands", ..Listing::default() };
    let loaded = match docs::cached(ctx, "commands", 1, force, load()).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            return Ok(docs::show_failure(view, state, listing, &reason, "https://jaywcjlove.github.io/linux-command/"));
        }
    };
    listing.warning = loaded.warning;
    Ok(docs::show_list(view, state, listing, docs::list(&loaded.data), |view, command| {
        let (title, url) = (ui::text(command, "title"), ui::text(command, "url"));
        let screen = json!({"page": true, "title": title, "file": command["file"], "url": url});
        let actions = vec![
            view.action("Open in Browser", "open", url),
            view.action("Show Details", "details", screen),
            view.action("Copy Detail URL", "copy", url),
        ];
        let mut row = ui::list_item(url, title, &docs::clip(ui::text(command, "subtitle"), 80), None, actions);
        row["props"]["icon"] = "Terminal".into();
        row
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_becomes_rows() {
        let index = json!({
            "ls": {"n": "ls", "p": "/ls", "d": "\u{663e}\u{793a}"},
            "[": {"n": "[", "p": "/a b?#/x", "d": null},
            "bare": {},
        });
        let found = commands(&index);
        let urls: Vec<&str> = found.iter().map(|c| ui::text(c, "url")).collect();
        assert_eq!(
            urls,
            [
                "https://jaywcjlove.github.io/linux-command/c/a%20b%3F%23%2Fx.html",
                "https://jaywcjlove.github.io/linux-command/c/bare.html",
                "https://jaywcjlove.github.io/linux-command/c/ls.html",
            ]
        );
        assert_eq!(found[2]["subtitle"], "\u{663e}\u{793a}");
        assert!(commands(&json!([1])).is_empty());
    }
}
