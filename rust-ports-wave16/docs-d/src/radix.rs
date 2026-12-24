//! Radix documentation: the page lists and descriptions come from the repository of the website.
use crate::{
    docs::{self, Listing, Step},
    html, literal,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const REPOSITORY: &str = "https://raw.githubusercontent.com/radix-ui/website/main";
const FILE_LIMIT: usize = 2 * 1024 * 1024;
const MAX_PAGES: usize = 200;

fn titles(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "colors" => ("Radix Colors", "Search Radix Colors"),
        "primitives" => ("Radix Primitives", "Search Radix Primitives"),
        "themes" => ("Radix Themes", "Search Radix Themes"),
        _ => return None,
    })
}

fn pages(source: &str, product: &str) -> Vec<Value> {
    let routes = literal::constant(source, &format!("{product}Routes")).unwrap_or_default();
    let mut pages = vec![];
    for group in docs::list(&routes) {
        for page in docs::list(&group["pages"]).iter().filter(|page| page["draft"] != true) {
            let slug = ui::text(page, "slug").trim_matches('/');
            if slug.is_empty() || slug.split('/').any(|part| part == "..") {
                continue;
            }
            pages.push(json!({
                "title": ui::clean_line(ui::text(page, "title"), 200),
                "section": ui::clean_line(ui::text(group, "label"), 200),
                "slug": slug,
                "url": format!("https://www.radix-ui.com/{slug}"),
            }));
        }
    }
    pages.truncate(MAX_PAGES);
    docs::unique(pages)
}

fn description(page: &str) -> String {
    let marked = html::inner(page, |tag| tag.name == "description").map(|text| ui::clean_line(&html::text(text), 1000));
    marked.filter(|text| !text.is_empty()).unwrap_or_else(|| docs::front_matter(page, "metaDescription"))
}

async fn load(product: &str) -> Result<Vec<Value>, String> {
    let mut pages = pages(&docs::get(&format!("{REPOSITORY}/utils/{product}Routes.ts"), FILE_LIMIT).await?, product);
    if pages.is_empty() {
        return Err("The page list in the Radix repository could not be read. It may have changed.".into());
    }
    let files = pages.iter().map(|page| format!("{REPOSITORY}/data/{}.mdx", ui::text(page, "slug"))).collect();
    // A page without a readable description still opens.
    for (page, file) in pages.iter_mut().zip(docs::many(files, FILE_LIMIT).await) {
        page["text"] = file.map(|file| description(&file)).unwrap_or_default().into();
    }
    Ok(pages)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (title, placeholder) = titles(command).ok_or("Unknown command")?;
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let view = ui::View::default();
    let mut listing = Listing { title, placeholder, nothing: "No pages", detail: true, ..Listing::default() };
    Ok(match docs::cached(ctx, command, 1, force, load(command)).await {
        Ok(loaded) => {
            listing.warning = loaded.warning;
            docs::show_list(view, state, listing, docs::list(&loaded.data), |view, page| {
                let mut row = docs::link_row(view, page);
                let about = match ui::text(page, "text") {
                    "" => "This page has no description.",
                    text => text,
                };
                let title = ui::escape_markdown(ui::text(page, "title"));
                let markdown = format!("## {title}\n\n{}", ui::escape_markdown(about));
                row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
                row
            })
        }
        Err(reason) => docs::show_failure(view, state, listing, &reason, &format!("https://www.radix-ui.com/{command}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_become_pages() {
        let source = "export const themesRoutes = [\n\t{\n\t\tlabel: \"Overview\",\n\t\tpages: [\n\
            \t\t\t{ title: \"Styling\", slug: \"themes/docs/styling\" },\n\
            \t\t\t{ title: \"Later\", slug: \"themes/later\", draft: true },\n\
            \t\t\t{ title: \"Odd\", slug: \"themes/../odd\" },\n\t\t],\n\t},\n];\n\n\
            export const all = themesRoutes.flatMap((r) => r.pages);";
        let found = pages(source, "themes");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["url"], "https://www.radix-ui.com/themes/docs/styling");
        assert_eq!(found[0]["section"], "Overview");
        assert!(pages(source, "colors").is_empty());
    }

    #[test]
    fn descriptions_come_from_the_page_or_its_header() {
        let header = "---\nmetaDescription: From the header.\n---\n# T\n";
        let page = format!("{header}<Description>\n\tFrom the\n\tpage &amp; more.\n</Description>");
        assert_eq!(description(&page), "From the page & more.");
        assert_eq!(description(header), "From the header.");
        assert_eq!(description("# T"), "");
    }
}
