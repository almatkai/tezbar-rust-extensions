//! LobeHub Icons: logos of AI products and models as SVG, PNG and avatar files.
//! The list comes from the `@lobehub/icons` npm package, the files from its GitHub repository.
use crate::shared::{self, Budget, Catalog, Draw, Step, Want, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "LobeHub Icons";
const CONTENTS: &str = "https://cdn.jsdelivr.net/npm/@lobehub/icons@latest/es/toc.json";
const FILES: &str = "https://raw.githubusercontent.com/lobehub/lobe-icons/refs/heads/master/packages";
/// Variants after the plain one: file suffix, name, and the flag that says it exists.
const VARIANTS: [(&str, &str, &str); 6] = [
    ("color", "Color", "hasColor"),
    ("brand-color", "Brand Color", "hasBrandColor"),
    ("brand", "Brand", "hasBrand"),
    ("text", "Text", "hasText"),
    ("text-cn", "Chinese Text", "hasTextCn"),
    ("text-color", "Text Color", "hasTextColor"),
];
const GROUPS: [(&str, &str); 4] =
    [("", "All Groups"), ("model", "Models"), ("provider", "Providers"), ("application", "Applications")];

static ICONS: Catalog = Catalog::new("icons");

fn parse(contents: &Value) -> Vec<Value> {
    let icon = |entry: &Value| {
        let id = ui::text(entry, "id");
        let usable = !id.is_empty() && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_alphanumeric());
        let has = |flag: &str| entry["param"][flag] == true;
        let variants: Vec<&str> = VARIANTS.iter().filter(|v| has(v.2)).map(|v| v.0).collect();
        usable.then(|| {
            json!({
                "id": id,
                "title": ui::clean_line(ui::text(entry, "title"), 200),
                "full": ui::clean_line(ui::text(entry, "fullTitle"), 200),
                "group": ui::text(entry, "group"),
                "site": ui::text(entry, "desc"),
                "avatar": has("hasAvatar"),
                "variants": variants,
            })
        })
    };
    shared::list(contents).iter().filter_map(icon).collect()
}

async fn fetch() -> Result<Value, String> {
    let icons = parse(&web::Request::get(CONTENTS).json().await?);
    if icons.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(Value::Array(icons))
}

/// `openai` or `openai-color`.
fn stem(id: &str, variant: &str) -> String {
    let dash = if variant.is_empty() { "" } else { "-" };
    format!("{}{dash}{variant}", id.to_lowercase())
}

fn svg_url(stem: &str) -> String {
    format!("{FILES}/static-svg/icons/{stem}.svg")
}

fn png_url(stem: &str, theme: &str) -> String {
    format!("{FILES}/static-png/{theme}/{stem}.png")
}

fn avatar_url(id: &str) -> String {
    format!("{FILES}/static-avatar/avatars/{}.webp", id.to_lowercase())
}

/// The most colourful drawing that shows the symbol rather than the name.
fn main_variant(icon: &Value) -> &str {
    let known = shared::strings(&icon["variants"]);
    ["color", "brand-color", "brand"].into_iter().find(|variant| known.contains(variant)).unwrap_or("")
}

fn want(stem: &str) -> Want {
    Want::new(&format!("lobe-{stem}"), svg_url(stem))
}

fn image(svg: Option<String>, stem: &str, budget: &mut Budget) -> Value {
    let picture = budget.take(svg.and_then(|svg| shared::picture(&svg)));
    // The app cannot draw every SVG; the PNG of the same logo is the next best thing.
    picture.unwrap_or_else(|| shared::themed(&png_url(stem, "light"), &png_url(stem, "dark")))
}

fn matching<'a>(icons: &'a [Value], query: &str, group: &str) -> Vec<&'a Value> {
    let fits = |icon: &&Value| {
        let names = VARIANTS.iter().filter(|v| shared::strings(&icon["variants"]).contains(&v.0)).map(|v| v.1);
        let names: Vec<&str> = names.collect();
        let fields = ["id", "title", "full", "group"].map(|key| ui::text(icon, key));
        let words = format!("{} {}", fields.join(" "), names.join(" ")).to_lowercase();
        (group.is_empty() || icon["group"] == group) && shared::has_words(&words, query)
    };
    let mut found: Vec<&Value> = icons.iter().filter(fits).collect();
    let rank = |icon: &Value| {
        let close = ["id", "title", "full"].map(|key| shared::closeness(ui::text(icon, key), query));
        if query.is_empty() { 0 } else { close.into_iter().min().unwrap_or(2) }
    };
    found.sort_by_cached_key(|icon| (rank(icon), ui::text(icon, "title").to_lowercase()));
    found
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let loaded = match ICONS.load(ctx, 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let query = ui::text(shared::top(state), "q").to_owned();
    let group = ui::text(shared::top(state), "group").to_owned();
    let found = matching(shared::list(&loaded.data), &query, &group);
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let stems: Vec<String> = page.iter().map(|icon| stem(ui::text(icon, "id"), main_variant(icon))).collect();
    let drawings = shared::svgs(ctx, &stems.iter().map(|stem| want(stem)).collect::<Vec<_>>()).await;

    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for ((icon, stem), svg) in page.iter().zip(&stems).zip(drawings) {
        let id = ui::text(icon, "id");
        let art = shared::art(&format!("lobe-{stem}"), &svg_url(stem));
        let mut ids = vec![
            view.action("Copy Component Name", "copy", id),
            view.action("Copy SVG", "copy-svg", art.clone()),
            view.action("Show All Variants", "push", json!({"icon": id})),
            view.action("Paste Component Name", "paste", id),
            view.action("Paste SVG", "paste-svg", art),
            view.action("Copy SVG URL", "copy", svg_url(stem)),
            view.action("Copy PNG URL for Light Theme", "copy", png_url(stem, "light")),
            view.action("Copy PNG URL for Dark Theme", "copy", png_url(stem, "dark")),
        ];
        let site = ui::text(icon, "site");
        if web::safe_link(site).is_some() {
            ids.push(view.action("Open Website", "open", site));
        }
        let title = [ui::text(icon, "full"), ui::text(icon, "title"), id].into_iter().find(|t| !t.is_empty());
        tiles.push(shared::tile(id, title.unwrap_or(id), "", image(svg, stem, &mut budget), ids));
    }
    let mut props = shared::searchable(state, "Search by name, group or variant");
    props["columns"] = json!(6);
    props["searchBarAccessory"] = view.dropdown("Group", &group, "group", GROUPS.into_iter());
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another name or group", &[])]
    } else {
        vec![shared::shelf(&window.title("icons"), tiles)]
    };
    draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, children)), loaded.stale.as_deref())
}

/// Every file of one icon.
async fn variants(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let loaded = match ICONS.load(ctx, 24, false, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let id = ui::text(shared::top(state), "icon").to_owned();
    let Some(icon) = shared::list(&loaded.data).iter().find(|icon| ui::text(icon, "id") == id) else {
        return shared::trouble(state, TITLE, "This icon is no longer in the collection.");
    };
    let query = ui::text(shared::top(state), "q");
    let known = shared::strings(&icon["variants"]);
    let shown: Vec<(&str, &str)> = [("", "Mono")]
        .into_iter()
        .chain(VARIANTS.iter().filter(|v| known.contains(&v.0)).map(|v| (v.0, v.1)))
        .filter(|(_, name)| shared::has_words(&name.to_lowercase(), query))
        .collect();
    let stems: Vec<String> = shown.iter().map(|(variant, _)| stem(&id, variant)).collect();
    let drawings = shared::svgs(ctx, &stems.iter().map(|stem| want(stem)).collect::<Vec<_>>()).await;
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for (((_, name), stem), svg) in shown.iter().zip(&stems).zip(drawings) {
        let art = shared::art(&format!("lobe-{stem}"), &svg_url(stem));
        let ids = vec![
            view.action("Copy SVG", "copy-svg", art.clone()),
            view.action("Paste SVG", "paste-svg", art),
            view.action("Copy SVG URL", "copy", svg_url(stem)),
            view.action("Download SVG", "save", shared::download(&svg_url(stem), &format!("{stem}.svg"))),
            view.action("Copy PNG URL for Light Theme", "copy", png_url(stem, "light")),
            view.action("Copy PNG URL for Dark Theme", "copy", png_url(stem, "dark")),
        ];
        tiles.push(shared::tile(stem, name, "SVG and PNG", image(svg, stem, &mut budget), ids));
    }
    if icon["avatar"] == true && shared::has_words("avatar", query) {
        let url = avatar_url(&id);
        let ids = vec![
            view.action("Copy Avatar URL", "copy", url.as_str()),
            view.action("Download Avatar", "save", shared::download(&url, &format!("{}.webp", id.to_lowercase()))),
        ];
        tiles.push(shared::tile("avatar", "Avatar", "WebP", json!({"source": url}), ids));
    }
    let mut props = shared::searchable(state, "Search variants");
    props["columns"] = json!(4);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No such variant", "Clear the search to see all variants", &[])]
    } else {
        vec![shared::shelf(ui::text(icon, "full"), tiles)]
    };
    draw.reply(shared::finish(view, state, &id, ui::node("Grid", props, children)), None)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let draw = match shared::step(ctx, op, payload, state, json!({"group": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, _) if verb == "group" => {
            shared::set(state, "group", ui::text(&payload["formValues"], "value"));
            shared::set(state, "start", 0);
            Draw::default()
        }
        Step::Act(..) => Draw::default(),
        Step::Draw(draw) => draw,
    };
    Ok(if shared::top(state)["icon"].is_string() {
        variants(ctx, state, draw).await
    } else {
        show(ctx, state, draw).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Value> {
        let entry = |id: &str, title: &str, group: &str, param: Value| {
            json!({"id": id, "title": title, "fullTitle": title, "group": group, "desc": "https://a.org", "param": param})
        };
        parse(&json!([
            entry("OpenAI", "OpenAI", "provider", json!({"hasText": true, "hasAvatar": true})),
            entry("Azure", "Azure", "provider", json!({"hasColor": true, "hasBrand": true})),
            entry("AzureAI", "Azure AI", "application", json!({"hasBrand": true, "hasBrandColor": true})),
            entry("../x", "bad", "model", json!({})),
            json!(null)
        ]))
    }

    #[test]
    fn the_main_drawing_is_the_most_colourful_symbol() {
        let icons = sample();
        assert_eq!(icons.len(), 3);
        let stems: Vec<_> = icons.iter().map(|icon| stem(ui::text(icon, "id"), main_variant(icon))).collect();
        assert_eq!(stems, ["openai", "azure-color", "azureai-brand-color"]);
    }

    #[test]
    fn search_uses_all_words_and_the_closest_name_first() {
        let icons = sample();
        let ids = |q: &str, group: &str| {
            matching(&icons, q, group).iter().map(|icon| ui::text(icon, "id").to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(ids("azure", ""), ["Azure", "AzureAI"]);
        assert_eq!(ids("ai", "provider"), ["OpenAI"]);
        assert_eq!(ids("provider color", ""), ["Azure"]);
        assert_eq!(ids("", ""), ["Azure", "AzureAI", "OpenAI"]);
        assert!(ids("нейросеть 🤖", "").is_empty());
    }
}
