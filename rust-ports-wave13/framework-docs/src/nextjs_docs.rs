//! Next.js docs: the page list and each page come from the docs folder of the Next.js repository.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TREE: &str = "https://api.github.com/repos/vercel/next.js/git/trees/canary:docs?recursive=1";
const RAW: &str = "https://raw.githubusercontent.com/vercel/next.js/canary/docs";
const SITE: &str = "https://nextjs.org";
const FILTERS: [(&str, &str); 3] = [("all", "All"), ("app/", "Using App Router"), ("pages/", "Using Pages Router")];
const PAGE_LIMIT: usize = 1_000_000;

/// "01-app/02-guides/index.mdx" is the page "app/guides".
fn slug(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = path
        .strip_suffix(".mdx")?
        .split('/')
        .map(|part| match part.split_once('-') {
            Some((order, name)) if order.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => part,
        })
        .collect();
    if parts.last() == Some(&"index") {
        parts.pop();
    }
    Some(parts.join("/"))
}

fn entry(path: &str) -> Option<Value> {
    let slug = slug(path)?;
    let mut parts = slug.split('/').filter(|p| !p.is_empty());
    let router = match parts.next() {
        None => return Some(json!({"title": "Introduction", "section": "Overview", "slug": "", "path": path})),
        Some("app") => "App Router".to_owned(),
        Some("pages") => "Pages Router".to_owned(),
        Some(other) => docs::title_case(other),
    };
    let area = parts.next().map(docs::title_case);
    let title = match slug.rsplit('/').next() {
        Some("app" | "pages") | None => router.clone(),
        Some(name) => docs::title_case(name),
    };
    // A page directly below the router heads the section of the pages below it.
    let section = match area {
        Some(area) if router.ends_with("Router") => format!("{router}: {area}"),
        _ => router,
    };
    Some(json!({"title": title, "section": section, "keywords": slug, "slug": slug, "path": path}))
}

async fn index() -> Result<Vec<Value>, String> {
    let tree = docs::get_json(TREE, 8 * 1024 * 1024).await?;
    let pages: Vec<Value> = docs::list(&tree["tree"])
        .iter()
        .filter(|file| file["type"] == "blob")
        .filter_map(|file| entry(ui::text(file, "path")))
        .collect();
    if pages.is_empty() {
        return Err("The Next.js documentation has moved, so no pages were found".into());
    }
    Ok(pages)
}

fn page_url(slug: &str) -> String {
    format!("{SITE}/docs/{slug}").trim_end_matches('/').to_owned()
}

// --- MDX to Markdown -------------------------------------------------------------------------

/// The value of `name="…"` in a code block header.
fn attribute<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let start = header.find(&format!("{name}=\""))? + name.len() + 2;
    header.get(start..)?.split('"').next()
}

/// Bytes in the tag at the start of `text`, including `{…}` values and quoted strings.
fn tag_length(text: &str) -> Option<usize> {
    let (mut depth, mut quote) = (0usize, None);
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) => {
                if c == open {
                    quote = None;
                }
            }
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '{') => depth += 1,
            (None, '}') => depth = depth.saturating_sub(1),
            (None, '>') if depth == 0 => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// Prose without comments and components. Inline code and simple HTML stay.
fn prose(text: &str, page: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['`', '<', '{']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('`') {
            let ticks = &rest[..rest.len() - rest.trim_start_matches('`').len()];
            let end = rest[ticks.len()..].find(ticks).map_or(ticks.len(), |n| n + 2 * ticks.len());
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        } else if rest.starts_with("{/*") {
            rest = rest.split_once("*/}").map_or("", |(_, after)| after);
        } else if rest.starts_with('{') {
            out.push('{');
            rest = &rest[1..];
        } else {
            let name: String = rest[1..]
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
                .collect();
            let length = match name.as_str() {
                "" | "https" | "http" | "details" | "summary" | "sup" | "sub" | "br" | "kbd" => None,
                _ => tag_length(rest),
            };
            match name.as_str() {
                "Check" => out.push_str("Yes:"),
                "Cross" => out.push_str("No:"),
                _ if length.is_none() => out.push('<'),
                _ => {}
            }
            rest = &rest[length.unwrap_or(1)..];
        }
    }
    out.push_str(rest);
    out.replace("](/", &format!("]({SITE}/")).replace("](#", &format!("]({page}#"))
}

/// Turns the body of a docs page into Markdown for one router.
fn markdown(body: &str, slug: &str) -> String {
    let url = page_url(slug);
    let hidden: &[&str] = match slug.split('/').next() {
        Some("app") => &["PagesOnly", "AgentsOnly"],
        Some("pages") => &["AppOnly", "AgentsOnly"],
        _ => &["AgentsOnly"],
    };
    let (mut out, mut text) = (String::new(), String::new());
    let mut skipping: Option<&str> = None;
    let mut fence: Option<&str> = None;
    for line in body.lines() {
        let bare = line.trim();
        let marks = bare.len() - bare.trim_start_matches('`').len();
        if let Some(open) = fence {
            if marks >= open.len() && marks == bare.len() {
                fence = None;
            }
            if skipping.is_none() {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        }
        if marks >= 3 {
            fence = Some(&bare[..marks]);
            if skipping.is_some() {
                continue;
            }
            out.push_str(&prose(&std::mem::take(&mut text), &url));
            let indent = &line[..line.len() - line.trim_start().len()];
            let header = &bare[marks..];
            if let Some(label) = attribute(header, "filename").or_else(|| attribute(header, "package")) {
                out.push_str(&format!("{indent}`{}`\n\n", label.replace('`', "")));
            }
            let language = header.split_whitespace().next().unwrap_or_default();
            out.push_str(&format!("{indent}{}{language}\n", &bare[..marks]));
            continue;
        }
        if let Some(tag) = skipping {
            if bare.strip_prefix("</").is_some_and(|t| t.starts_with(tag)) {
                skipping = None;
            }
            continue;
        }
        skipping = hidden
            .iter()
            .find(|tag| bare.strip_prefix('<').is_some_and(|t| t.starts_with(**tag)))
            .copied();
        if skipping.is_none() {
            text.push_str(line);
            text.push('\n');
        }
    }
    out.push_str(&prose(&text, &url));
    out
}

/// Loads a page. Many Pages Router pages only name the App Router page that holds their text.
async fn read(page: &Value, pages: &[Value]) -> Result<String, String> {
    let slug = ui::text(page, "slug");
    let source = docs::get(&format!("{RAW}/{}", ui::text(page, "path")), PAGE_LIMIT).await?;
    let (header, body) = docs::front_matter(&source);
    let title = header.get("title").map_or(ui::text(page, "title"), String::as_str);
    let mut text = format!("# {}\n\n", ui::escape_markdown(title));
    if let Some(about) = header.get("description") {
        text.push_str(&format!("{about}\n\n"));
    }
    match header.get("source") {
        Some(shared) => {
            let origin = pages
                .iter()
                .find(|p| ui::text(p, "slug") == shared.trim_matches('/'))
                .ok_or("This page points to text that is missing from the index. Refresh the list and try again.")?;
            let shared = docs::get(&format!("{RAW}/{}", ui::text(origin, "path")), PAGE_LIMIT).await?;
            text.push_str(&markdown(docs::front_matter(&shared).1, slug));
        }
        None => text.push_str(&markdown(body, slug)),
    }
    Ok(ui::bounded(&text, 1_500_000))
}

// --- Screens ---------------------------------------------------------------------------------

async fn show_page(ctx: &ExtensionContext, state: &mut Value, page: &Value) -> Value {
    let result = match docs::cached(ctx, "pages", false, index()).await {
        Ok(pages) => read(page, docs::list(&pages.data)).await,
        Err(reason) => Err(reason),
    };
    let title = ui::text(page, "title");
    let url = page_url(ui::text(page, "slug"));
    let mut view = ui::View::default();
    let mut actions = view.link_actions("Open in Browser", "Copy URL", &url);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let text = match result {
        Ok(text) => {
            actions.push(refresh);
            text
        }
        Err(reason) => {
            actions.insert(0, refresh);
            docs::failure_text("Could not load this page", &reason)
        }
    };
    docs::show_page(view, state, title, &text, actions, vec![])
}

async fn show(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    if state["screen"].is_object() {
        let page = state["screen"].clone();
        return show_page(ctx, state, &page).await;
    }
    if !state["filter"].is_string() {
        state["filter"] = docs::remembered(ctx, "router").await.into();
    }
    let known = |value: &str| FILTERS.iter().find(|(id, _)| *id == value).map_or("all", |(id, _)| *id);
    let filter = known(ui::text(state, "filter"));
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "Next.js Documentation",
        placeholder: "Search documentation",
        nothing: "No pages for this router",
        dropdown: Some(view.dropdown("Filter", filter, "filter", FILTERS.into_iter())),
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "pages", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, "https://nextjs.org/docs"),
    };
    listing.warning = loaded.warning;
    let pages: Vec<Value> = docs::list(&loaded.data)
        .iter()
        .filter(|page| filter == "all" || format!("{}/", ui::text(page, "slug")).starts_with(filter))
        .cloned()
        .collect();
    docs::show_list(view, state, listing, &pages, |view, page| {
        let slug = ui::text(page, "slug");
        let mut actions = vec![view.action("Read Page", "read", page.clone())];
        actions.extend(view.link_actions("Open in Browser", "Copy URL", &page_url(slug)));
        ui::list_item(ui::text(page, "path"), ui::text(page, "title"), "", Some(slug), actions)
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, page) if verb == "read" => {
            docs::push(
                state,
                json!({"page": true, "slug": page["slug"], "path": page["path"], "title": page["title"]}),
            );
            false
        }
        Step::Verb(verb, _) if verb == "filter" => {
            let choice = docs::chosen(payload).to_owned();
            docs::remember(ctx, "router", &choice).await?;
            state["filter"] = choice.into();
            state["shown"] = docs::PAGE.into();
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    Ok(show(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_paths_become_page_addresses() {
        assert_eq!(slug("01-app/02-guides/index.mdx").as_deref(), Some("app/guides"));
        assert_eq!(slug("01-app/03-api/use-router.mdx").as_deref(), Some("app/api/use-router"));
        assert_eq!(slug("index.mdx").as_deref(), Some(""));
        assert_eq!(slug("notes.txt"), None);
        assert_eq!(page_url(""), "https://nextjs.org/docs");
    }

    #[test]
    fn entries_are_grouped_by_router_and_area() {
        let page = entry("02-pages/03-building/01-routing/02-dynamic-routes.mdx").unwrap();
        assert_eq!(page["title"], "Dynamic Routes");
        assert_eq!(page["section"], "Pages Router: Building");
        assert_eq!(entry("01-app/index.mdx").unwrap()["title"], "App Router");
        assert_eq!(entry("03-architecture/fast-refresh.mdx").unwrap()["section"], "Architecture");
    }

    #[test]
    fn only_text_for_the_chosen_router_is_kept() {
        let body = "Both\n<AppOnly>\nApp text\n```js\n</AppOnly>\n```\n</AppOnly>\n<PagesOnly>\nPages text\n</PagesOnly>\nEnd\n";
        let app = markdown(body, "app/x");
        assert!(app.contains("App text") && app.contains("End") && !app.contains("Pages text"), "{app}");
        let pages = markdown(body, "pages/x");
        assert!(!pages.contains("App text") && !pages.contains("```") && pages.contains("Pages text"), "{pages}");
        let other = markdown(body, "architecture/x");
        assert!(other.contains("App text") && other.contains("Pages text"), "{other}");
    }

    #[test]
    fn components_go_and_code_stays() {
        let body = concat!(
            "{/* hidden\nnote */}Use `<Image />` with [links](/docs/a) and [here](#b).\n",
            "<Image\n  alt=\"a > b\"\n  style={{ width: '1}' }}\n/>\nAfter <Check size={18} /> ok <br/> 1 < 2\n",
            "  ```tsx filename=\"app/page.tsx\" switcher\n  <Image />\n  ```\n",
        );
        assert_eq!(
            markdown(body, "app/x"),
            concat!(
                "Use `<Image />` with [links](https://nextjs.org/docs/a) and [here](https://nextjs.org/docs/app/x#b).\n",
                "\nAfter Yes: ok <br/> 1 < 2\n",
                "  `app/page.tsx`\n\n  ```tsx\n  <Image />\n  ```\n",
            )
        );
    }

    #[test]
    fn broken_pages_do_not_panic() {
        for text in ["", "<", "`", "{/*", "<Image alt=\"", "```", "```js filename=\"", "<Ж🚀>", "{", "``` `", "<AppOnly>"] {
            markdown(text, "app");
            markdown(&format!("я{text}🚀"), "");
        }
    }
}
