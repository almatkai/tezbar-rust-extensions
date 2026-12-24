//! Kubernetes docs: every page of the documentation in the chosen language, found by its title.
//! The search service of the Raycast version is gone, so the list comes from the website's own menu.
use crate::{
    docs::{self, Listing, Step},
    menu,
};
use serde_json::Value;
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://kubernetes.io/";
const LANGUAGES: [&str; 13] = ["en", "de", "id", "ja", "zh", "ko", "fr", "it", "es", "pt", "ru", "pl", "uk"];

/// Where a language starts on the website. English has no folder of its own.
fn root(language: &str) -> String {
    match language {
        "en" => SITE.into(),
        "zh" => format!("{SITE}zh-cn/"),
        "pt" => format!("{SITE}pt-br/"),
        other => format!("{SITE}{other}/"),
    }
}

/// The addresses between `top` and a page, from the highest one.
fn above<'a>(url: &'a str, top: &str) -> Vec<&'a str> {
    let slashes = url.match_indices('/').map(|(at, _)| at + 1);
    slashes.filter(|end| *end > top.len() && *end < url.len()).map(|end| &url[..end]).collect()
}

fn pages(page: &str, language: &str) -> Vec<Value> {
    let top = format!("{}docs/", root(language));
    let mut found = menu::links(page, SITE, |_| false, |tag| tag.has_class("td-sidebar-link"));
    found.retain(|entry| ui::text(entry, "url").strip_prefix(top.as_str()).is_some_and(|rest| !rest.is_empty()));
    let text = |entry: &Value, key: &str| ui::text(entry, key).to_owned();
    let names: HashMap<String, String> = found.iter().map(|e| (text(e, "url"), text(e, "title"))).collect();
    for entry in &mut found {
        let url = text(entry, "url");
        let parents: Vec<&str> = above(&url, &top).into_iter().filter_map(|url| names.get(url)).map(String::as_str).collect();
        let (section, path) = match parents.split_first() {
            Some((section, path)) => ((*section).to_owned(), path.join(" \u{203a} ")),
            None => (text(entry, "title"), String::new()),
        };
        entry["section"] = section.into();
        entry["subtitle"] = path.into();
    }
    docs::group(&mut found);
    found
}

async fn load(language: &str) -> Result<Vec<Value>, String> {
    let page = docs::get(&format!("{}docs/home/", root(language)), 8 * 1024 * 1024).await?;
    let found = pages(&page, language);
    if found.is_empty() {
        return Err("The menu of the Kubernetes documentation has changed and could not be read".into());
    }
    Ok(found)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let wanted = ui::text(&payload["preferences"], "language");
    let language = LANGUAGES.into_iter().find(|code| *code == wanted).unwrap_or("en");
    let query = ui::text(state, "query").to_owned();
    let website = match query.as_str() {
        "" => format!("{}docs/home/", root(language)),
        words => format!("{}search/?q={}", root(language), docs::encode(words)),
    };
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "Kubernetes Documentation",
        placeholder: "Search page titles",
        nothing: "No pages",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, &format!("pages-{language}"), force, load(language)).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(view, state, listing, &reason, &website)),
    };
    listing.warning = loaded.warning;
    listing.shared = vec![view.action(if query.is_empty() { "Open Website" } else { "Search the Website" }, "open", website)];
    Ok(docs::show_list(view, state, listing, docs::list(&loaded.data), |view, entry| {
        docs::link_row(view, entry, (!query.is_empty()).then(|| ui::text(entry, "section")))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_know_what_is_above_them() {
        let link = |path: &str, title: &str| format!("<a href={path} class=\"x td-sidebar-link y\" id=m><span>{title}</span></a>");
        let page = [
            "<a href=/docs/no/>No</a>".to_owned(),
            link("/de/docs/", "Dokumentation"),
            link("/de/docs/concepts/", "Konzepte"),
            link("/de/docs/tasks/", "Aufgaben"),
            link("/de/docs/concepts/overview/", "\u{dc}bersicht"),
            link("/de/docs/concepts/overview/pods/", "Pods"),
            link("/docs/english/", "English"),
        ];
        let found = pages(&page.concat(), "de");
        let short: Vec<_> = found.iter().map(|e| ["section", "title", "subtitle"].map(|key| ui::text(e, key))).collect();
        let expected = [
            ["Konzepte", "Konzepte", ""],
            ["Konzepte", "\u{dc}bersicht", ""],
            ["Konzepte", "Pods", "\u{dc}bersicht"],
            ["Aufgaben", "Aufgaben", ""],
        ];
        assert_eq!(short, expected);
        assert!(pages("<p>", "en").is_empty());
    }

    #[test]
    fn languages_have_their_own_folders() {
        assert_eq!(root("en"), "https://kubernetes.io/");
        assert_eq!(root("zh"), "https://kubernetes.io/zh-cn/");
        assert_eq!(root("pt"), "https://kubernetes.io/pt-br/");
        assert_eq!(above("https://a/docs/x/y/", "https://a/docs/"), ["https://a/docs/x/"]);
    }
}
