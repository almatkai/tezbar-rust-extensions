//! Reka UI: the component list from the project's repository, with a short summary of each page.
use crate::shared::{self, Fact, Stored};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const LIST: &str = "https://api.github.com/repos/unovue/reka-ui/contents/docs/content/docs/components";
const RAW: &str = "https://raw.githubusercontent.com/unovue/reka-ui/refs/heads/v2/docs/content/docs/components";
const DAY: i64 = 24 * 60 * 60;
/// Pages read at the same time.
const PARALLEL: usize = 6;

fn title(slug: &str) -> String {
    slug.split('-')
        .map(|word| {
            let mut letters = word.chars();
            letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Description, features and anatomy of one documentation page.
fn parse(page: &str) -> Value {
    let description = page
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
        .and_then(|(front, _)| front.lines().find_map(|line| line.strip_prefix("description:")))
        .map(|text| ui::clean_line(text.trim().trim_matches(['"', '\'']), 1000))
        .unwrap_or_default();
    let features: Vec<String> = page
        .split_once(":features=\"[")
        .and_then(|(_, rest)| rest.split_once("]\""))
        .map(|(inner, _)| quoted(inner))
        .unwrap_or_default();
    let anatomy = page
        .split_once("## Anatomy")
        .and_then(|(_, rest)| rest.split_once("<template>"))
        .and_then(|(_, rest)| rest.split_once("</template>"))
        .map(|(inner, _)| ui::bounded(&outdent(inner), 6000))
        .unwrap_or_default();
    json!({"description": description, "features": features, "anatomy": anatomy})
}

/// The strings of a JavaScript array literal.
fn quoted(source: &str) -> Vec<String> {
    let mut found = vec![];
    let mut current: Option<(char, String)> = None;
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        match &mut current {
            None if matches!(c, '\'' | '"' | '`') => current = Some((c, String::new())),
            None => {}
            Some((_, text)) if c == '\\' => text.extend(chars.next()),
            Some((quote, text)) if c == *quote => {
                found.push(ui::clean_line(text, 400));
                current = None;
            }
            Some((_, text)) => text.push(c),
        }
    }
    found.truncate(30);
    found
}

fn outdent(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let indent = lines.iter().map(|line| line.len() - line.trim_start().len()).min().unwrap_or(0);
    lines.iter().map(|line| line.get(indent..).unwrap_or(line)).collect::<Vec<_>>().join("\n")
}

fn request(url: String, token: &str) -> Request {
    let request = Request::get(url).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
    if token.is_empty() { request } else { request.bearer(token) }
}

async fn fetch(token: String) -> Result<Value, String> {
    let reply = request(LIST.into(), &token).send().await?;
    match reply.status {
        401 => return Err("GitHub rejected the token. Check \"GitHub PAT\" in the extension settings.".into()),
        403 | 429 => {
            return Err("GitHub is limiting requests from this computer. Try again later, or add a personal access token in the extension settings.".into())
        }
        _ => {}
    }
    let files = reply.success()?.json()?;
    let mut slugs: Vec<String> = shared::list(&files)
        .iter()
        .filter_map(|file| ui::text(file, "name").strip_suffix(".md"))
        .filter(|slug| !slug.is_empty() && slug.len() < 80 && slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .map(str::to_owned)
        .collect();
    slugs.sort();
    slugs.truncate(300);
    if slugs.is_empty() {
        return Err("The component list on GitHub is empty".into());
    }
    let mut components = vec![];
    for group in slugs.chunks(PARALLEL) {
        let mut pages = tokio::task::JoinSet::new();
        for slug in group {
            let slug = slug.clone();
            pages.spawn(async move {
                // The raw file server needs no token, so it is not sent there.
                let page = Request::get(format!("{RAW}/{slug}.md")).limit(512 * 1024).send().await;
                let page = page.and_then(|reply| reply.success()).map(|reply| reply.text());
                let mut component = parse(page.as_deref().unwrap_or_default());
                component["slug"] = json!(slug);
                component["missing"] = json!(page.is_err());
                component
            });
        }
        while let Some(Ok(component)) = pages.join_next().await {
            components.push(component);
        }
    }
    if components.iter().all(|c| c["missing"] == true) {
        return Err("The component pages could not be read. Check your connection.".into());
    }
    components.sort_by(|a, b| ui::text(a, "slug").cmp(ui::text(b, "slug")));
    Ok(json!(components))
}

fn markdown(component: &Value, preferences: &Value) -> String {
    let wanted = |name: &str| preferences[name].as_bool().unwrap_or(true);
    let mut text = format!("# {}\n", ui::escape_markdown(&title(ui::text(component, "slug"))));
    if component["missing"] == true {
        text.push_str("\nThis page could not be loaded. Use Refresh to try again.\n");
    }
    let description = ui::text(component, "description");
    if wanted("description") && !description.is_empty() {
        text.push_str(&format!("\n{}\n", ui::escape_markdown(description)));
    }
    let features = shared::list(&component["features"]);
    if wanted("features") && !features.is_empty() {
        text.push_str("\n## Features\n\n");
        for feature in features {
            text.push_str(&format!("- {}\n", ui::escape_markdown(feature.as_str().unwrap_or_default())));
        }
    }
    let anatomy = ui::text(component, "anatomy");
    if wanted("anatomy") && !anatomy.is_empty() {
        text.push_str(&format!("\n## Anatomy\n\n```vue\n{}\n```\n", anatomy.replace("```", "'''")));
    }
    text
}

fn render(state: &mut Value, preferences: &Value, stored: &Stored) -> Value {
    let mut view = View::default();
    let mut rows = vec![];
    for component in shared::list(&stored.value) {
        let slug = ui::text(component, "slug");
        let url = format!("https://reka-ui.com/docs/components/{slug}");
        let ids = vec![
            view.action("Open Documentation", "open", url.as_str()),
            shared::copy(&mut view, "Copy Documentation Link", &url, "Link copied"),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let mut row = shared::row(slug, &title(slug), "", "Document", ids);
        let link = Fact::Link("Documentation", format!("reka-ui.com/{slug}"), url);
        row["children"] = json!([shared::item_detail(&markdown(component, preferences), vec![link])]);
        rows.push(row);
    }
    let root = ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search components"}), rows);
    let reply = shared::finish(view, state, "Reka UI Components", root);
    match &stored.warning {
        Some(reason) => shared::with_notice(reply, &format!("Showing the saved list. {reason}"), false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    if op == shared::ACTION {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            force = verb == "refresh";
        }
    }
    let token = payload["preferences"]["ghPat"].as_str().unwrap_or_default().trim().to_owned();
    match shared::cached(ctx, "components", DAY, force, fetch(token)).await {
        Ok(stored) => Ok(render(state, &payload["preferences"], &stored)),
        Err(reason) => Ok(shared::failure(state, "Components could not be loaded", &reason, true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read() {
        let page = "---\ntitle: Date Field\ndescription: \"Pick a date — дата 😀\"\n---\n\n<Highlights\n  :features=\"[\n    'It\\'s keyboard friendly',\n    'Supports `asChild`',\n  ]\"\n/>\n\n## Anatomy\n\n```vue\n<script setup>\n</script>\n\n<template>\n  <DateFieldRoot>\n    <DateFieldInput />\n  </DateFieldRoot>\n</template>\n```\n";
        let parsed = parse(page);
        assert_eq!(parsed["description"], "Pick a date — дата 😀");
        assert_eq!(parsed["features"], json!(["It's keyboard friendly", "Supports `asChild`"]));
        assert_eq!(parsed["anatomy"], "<DateFieldRoot>\n  <DateFieldInput />\n</DateFieldRoot>");
        assert_eq!(title("date-field"), "Date Field");
    }

    #[test]
    fn odd_pages_do_not_break() {
        let long = "'".repeat(100_000);
        for page in ["", "---", "---\ndescription:", ":features=\"[ 'open", "## Anatomy <template>", "я".repeat(9).as_str(), &long] {
            assert_eq!(parse(page)["anatomy"], "", "{:.20}", page);
        }
        assert_eq!(title(""), "");
    }
}
