//! Supabase docs: links from the sitemap of the documentation site.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITEMAP: &str = "https://supabase.com/docs/sitemap.xml";
const SITE: &str = "https://supabase.com/docs";

fn section(folders: &[&str]) -> String {
    match folders {
        [] => "Overview".into(),
        ["guides", area, ..] => docs::title_case(area),
        ["reference", product, rest @ ..] => {
            let name = match *product {
                "api" => "Management API".into(),
                "csharp" => "C#".into(),
                "tanstack_db" => "TanStack DB".into(),
                other => docs::title_case(other),
            };
            // Older library versions have their own folder.
            match rest.first().filter(|v| v.starts_with('v') && v[1..].bytes().all(|b| b.is_ascii_digit())) {
                Some(version) => format!("{name} Reference {version}"),
                None => format!("{name} Reference"),
            }
        }
        [folder, ..] => docs::title_case(folder),
    }
}

fn entry(address: &str) -> Option<Value> {
    let url = web::safe_link(&address.trim().replace("&amp;", "&"))?;
    let path = url.strip_prefix(SITE)?;
    if !(path.is_empty() || path.starts_with('/')) || path.ends_with(".xml") {
        return None;
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let (title, section) = match parts.split_last() {
        None => ("Introduction".into(), "Overview".into()),
        // The first page of a guide or library belongs with the pages below it.
        Some((name, ["guides" | "reference"])) => (docs::title_case(name), section(&parts)),
        Some((name, folders)) => (docs::title_case(name), section(folders)),
    };
    Some(json!({"title": title, "section": section, "url": url}))
}

/// Reads the page addresses. Pages of one section are kept together, guides before references.
fn pages(sitemap: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut pages: Vec<Value> = sitemap
        .split("<loc>")
        .skip(1)
        .filter_map(|part| entry(part.split_once("</loc>")?.0))
        .filter(|page| seen.insert(ui::text(page, "url").to_owned()))
        .collect();
    let mut order: HashMap<String, (bool, usize)> = HashMap::new();
    for page in &pages {
        let (name, next) = (ui::text(page, "section"), order.len());
        order.entry(name.to_owned()).or_insert((name.contains(" Reference"), next));
    }
    pages.sort_by_key(|page| order.get(ui::text(page, "section")).copied());
    pages
}

async fn index() -> Result<Vec<Value>, String> {
    let pages = pages(&docs::get(SITEMAP, 8 * 1024 * 1024).await?);
    if pages.is_empty() {
        return Err("The Supabase sitemap has changed, so no pages were found".into());
    }
    Ok(pages)
}

async fn show(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let view = ui::View::default();
    let mut listing = Listing {
        title: "Supabase Documentation",
        placeholder: "Search Supabase documentation",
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
        let actions = view.link_actions("Open in Browser", "Copy URL", url);
        ui::list_item(url, ui::text(page, "title"), "", Some(ui::text(page, "section")), actions)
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
    fn sitemap_pages_are_named_grouped_and_unique() {
        let xml = "<urlset>\
            <url><loc>https://supabase.com/docs/guides/auth</loc></url>\
            <url><loc>https://supabase.com/docs/reference/javascript/sign-in</loc></url>\
            <url><loc>\n https://supabase.com/docs/guides/auth/row-level-rls </loc></url>\
            <url><loc>https://supabase.com/docs/guides/auth</loc></url>\
            <url><loc>https://supabase.com/docs/reference/javascript/v1/sign-up</loc></url>\
            <url><loc>https://supabase.com/docsearch</loc></url>\
            <url><loc>https://example.com/docs/guides/x</loc></url>\
            <url><loc>javascript:alert(1)</loc></url><url><loc>https://supabase.com/docs/faq";
        let rows: Vec<_> = pages(xml)
            .iter()
            .map(|p| format!("{} | {}", ui::text(p, "title"), ui::text(p, "section")))
            .collect();
        assert_eq!(
            rows,
            [
                "Auth | Auth",
                "Row Level RLS | Auth",
                "Sign In | JavaScript Reference",
                "Sign Up | JavaScript Reference v1",
            ]
        );
    }

    #[test]
    fn odd_addresses_do_not_panic() {
        for address in ["", "https://supabase.com/docs", "https://supabase.com/docs/", "https://supabase.com/docs/faq",
            "https://supabase.com/docs/reference/dart/vé", "https://supabase.com/docs/reference//v"] {
            entry(address);
        }
        assert_eq!(entry(SITE).unwrap()["title"], "Introduction");
        assert_eq!(entry("https://supabase.com/docs/faq").unwrap()["title"], "FAQ");
        assert!(pages("not xml").is_empty());
    }
}
