//! Heroicons: search the icon set and copy or paste an icon as SVG, JSX or an import.
//! The list of names and the drawings come from the `heroicons` npm package at run time.
use crate::shared::{self, Budget, Catalog, Draw, Step, Want, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Heroicons";
const PACKAGE: &str = "https://data.jsdelivr.com/v1/packages/npm/heroicons";
const FILES: &str = "https://cdn.jsdelivr.net/npm/heroicons@2";
const TEMPLATE: &str = "import { %icon_name% } from '@heroicons/%library%/%icon_path%'";
/// Id, title, and folder in the package.
const VARIANTS: [(&str, &str, &str); 3] =
    [("outline", "Outline", "24/outline"), ("solid", "Solid", "24/solid"), ("mini", "Mini", "20/solid")];
/// Preference value and action title.
const ACTIONS: [(&str, &str); 9] = [
    ("pasteJSX", "Paste JSX"),
    ("pasteSVG", "Paste SVG"),
    ("pasteReactImport", "Paste React Import"),
    ("pasteVueImport", "Paste Vue Import"),
    ("copyJSX", "Copy JSX"),
    ("copySVG", "Copy SVG"),
    ("copyReactImport", "Copy React Import"),
    ("copyVueImport", "Copy Vue Import"),
    ("copyName", "Copy Name"),
];

static ICONS: Catalog = Catalog::new("icons");

/// `[variant, name]` for each drawing in the package.
fn parse(listing: &Value) -> Vec<Value> {
    let files = || shared::list(&listing["files"]).iter().map(|file| ui::text(file, "name"));
    let mut icons = Vec::new();
    for (id, _, folder) in VARIANTS {
        let name = |file: &str| {
            let name = file.trim_start_matches('/').strip_prefix(folder)?.strip_prefix('/')?.strip_suffix(".svg")?.to_owned();
            (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(name)
        };
        let mut names: Vec<_> = files().filter_map(name).collect();
        names.sort_unstable();
        icons.extend(names.into_iter().map(|name| json!([id, name])));
    }
    icons
}

async fn fetch() -> Result<Value, String> {
    let resolved = web::Request::get(format!("{PACKAGE}/resolved?specifier=2")).json().await?;
    let version = ui::text(&resolved, "version");
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)) {
        return Err("The current version of Heroicons could not be read".into());
    }
    let icons = parse(&web::Request::get(format!("{PACKAGE}@{version}?structure=flat")).json().await?);
    if icons.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(Value::Array(icons))
}

fn part(icon: &Value, at: usize) -> &str {
    icon[at].as_str().unwrap_or_default()
}

fn folder(variant: &str) -> &'static str {
    VARIANTS.iter().find(|(id, ..)| *id == variant).map_or(VARIANTS[0].2, |(.., folder)| folder)
}

fn want(icon: &Value) -> Want {
    let (folder, name) = (folder(part(icon, 0)), part(icon, 1));
    Want::new(&format!("{folder}-{name}"), format!("{FILES}/{folder}/{name}.svg"))
}

/// Each word with a capital letter.
fn words(name: &str, between: &str) -> String {
    let words: Vec<_> = name.split('-').map(|word| word[..word.len().min(1)].to_uppercase() + word.get(1..).unwrap_or_default()).collect();
    words.join(between)
}

/// React writes these attributes in camel case. `aria-` and `data-` attributes stay as they are.
fn jsx(svg: &str) -> String {
    let names = [
        ("fill-rule", "fillRule"),
        ("clip-rule", "clipRule"),
        ("stroke-width", "strokeWidth"),
        ("stroke-linecap", "strokeLinecap"),
        ("stroke-linejoin", "strokeLinejoin"),
    ];
    names.iter().fold(svg.to_owned(), |svg, (from, to)| svg.replace(&format!(" {from}="), &format!(" {to}=")))
}

fn import(payload: &Value, icon: &Value, library: &str) -> String {
    let template = ui::text(&payload["preferences"], "importTemplate");
    let template = if template.trim().is_empty() { TEMPLATE } else { template };
    template
        .replace("%icon_name%", &format!("{}Icon", words(part(icon, 1), "")))
        .replace("%library%", library)
        .replace("%icon_path%", folder(part(icon, 0)))
}

/// The two preferred actions first, then the others.
fn ordered(payload: &Value) -> Vec<(&'static str, &'static str)> {
    let preferred = |key: &str| ui::text(&payload["preferences"], key).to_owned();
    let (first, second) = (preferred("primaryAction"), preferred("secondaryAction"));
    let mut actions = ACTIONS.to_vec();
    actions.sort_by_key(|(id, _)| if *id == first { 0 } else if *id == second { 1 } else { 2 });
    actions
}

async fn deliver(ctx: &ExtensionContext, payload: &Value, data: &Value) -> CoreResult {
    let (action, icon) = (ui::text(data, "do"), &data["icon"]);
    let text = match action.trim_start_matches("copy").trim_start_matches("paste") {
        "JSX" => jsx(&shared::svg(ctx, &want(icon)).await?),
        "SVG" => shared::svg(ctx, &want(icon)).await?,
        "ReactImport" => import(payload, icon, "react"),
        "VueImport" => import(payload, icon, "vue"),
        _ => part(icon, 1).to_owned(),
    };
    if action.starts_with("paste") {
        return shared::paste(ctx, &text).await;
    }
    shared::copy(ctx, &text).await
}

fn matching<'a>(icons: &'a [Value], variant: &str, query: &str) -> Vec<&'a Value> {
    let query = query.replace(['-', '_'], " ");
    let name = |icon: &Value| part(icon, 1).replace('-', " ");
    let chosen = |icon: &Value| variant == "all" || variant == part(icon, 0);
    let mut found: Vec<_> = icons.iter().filter(|icon| chosen(icon) && shared::has_words(&name(icon), &query)).collect();
    if !query.trim().is_empty() {
        found.sort_by_key(|icon| shared::closeness(&name(icon), &query));
    }
    found
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, draw: Draw) -> Value {
    let loaded = match ICONS.load(ctx, 7 * 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let top = shared::top(state);
    let variant = VARIANTS.iter().find(|(id, ..)| top["variant"] == *id).map_or("all", |(id, ..)| id);
    let found = matching(shared::list(&loaded.data), variant, ui::text(top, "q"));
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let wants: Vec<_> = page.iter().map(|icon| want(icon)).collect();
    let drawings = shared::svgs(ctx, &wants).await;
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let actions = ordered(payload);
    let mut tiles = Vec::new();
    for (icon, svg) in page.iter().zip(drawings) {
        let (variant, name) = (part(icon, 0), part(icon, 1));
        let ids = actions.iter().map(|(id, title)| view.action(title, "deliver", json!({"do": id, "icon": icon}))).collect();
        let picture = budget.take(svg.as_deref().and_then(shared::picture));
        let label = VARIANTS.iter().find(|(id, ..)| *id == variant).map_or("", |(_, title, _)| title);
        tiles.push(shared::tile(&format!("{variant}-{name}"), &words(name, " "), label, picture.unwrap_or_else(shared::blank), ids));
    }
    let mut props = shared::searchable(state, "Search icons");
    props["columns"] = json!(8);
    let options = std::iter::once(("all", "All")).chain(VARIANTS.iter().map(|(id, title, _)| (*id, *title)));
    props["searchBarAccessory"] = view.dropdown("Icon variant", variant, "variant", options);
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another word", &[])]
    } else {
        vec![shared::shelf(&window.title("icons"), tiles)]
    };
    draw.reply(shared::finish_loaded(view, state, TITLE, ui::node("Grid", props, children)), loaded.stale.as_deref())
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    shared::typing(op).await;
    let first = match op {
        "extension:run-command" => json!({"variant": shared::recall(ctx, "variant").await}),
        _ => Value::Null,
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => {
            if verb == "deliver" {
                return deliver(ctx, payload, &data).await;
            }
            if verb == "variant" {
                let variant = ui::text(&payload["formValues"], "value");
                shared::pick(state, "variant", variant);
                shared::remember(ctx, "variant", variant).await;
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    Ok(show(ctx, payload, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_listing_gives_the_three_variants() {
        let file = |name: &str| json!({"name": name});
        let files = [file("/24/outline/x-mark.svg"), file("/20/solid/x-mark.svg"), file("/24/solid/bell.svg"), file("/16/solid/bell.svg"), file("/24/outline/../a.svg"), file("/LICENSE"), json!(null)];
        let icons = parse(&json!({"files": files}));
        assert_eq!(icons, [json!(["outline", "x-mark"]), json!(["solid", "bell"]), json!(["mini", "x-mark"])]);
    }

    #[test]
    fn imports_follow_the_template() {
        let icon = json!(["mini", "arrow-down-on-square"]);
        assert_eq!(import(&json!({}), &icon, "vue"), "import { ArrowDownOnSquareIcon } from '@heroicons/vue/20/solid'");
        let own = json!({"preferences": {"importTemplate": "import %icon_name% from '%library%'"}});
        assert_eq!(import(&own, &icon, "react"), "import ArrowDownOnSquareIcon from 'react'");
    }

    #[test]
    fn jsx_renames_only_attributes_that_react_renames() {
        let svg = "<svg fill=\"none\" stroke-width=\"1.5\" aria-hidden=\"true\"><path stroke-linecap=\"round\" fill-rule=\"evenodd\"/></svg>";
        assert_eq!(jsx(svg), "<svg fill=\"none\" strokeWidth=\"1.5\" aria-hidden=\"true\"><path strokeLinecap=\"round\" fillRule=\"evenodd\"/></svg>");
    }

    #[test]
    fn the_preferred_actions_come_first() {
        let order = ordered(&json!({"preferences": {"primaryAction": "copyName", "secondaryAction": "copySVG"}}));
        assert_eq!((order.len(), order[0].0, order[1].0, order[2].0), (9, "copyName", "copySVG", "pasteJSX"));
        assert_eq!(ordered(&json!({"preferences": {"primaryAction": "copySVG", "secondaryAction": "copySVG"}})).len(), 9);
    }

    #[test]
    fn close_names_come_first() {
        let icons = [json!(["outline", "arrow-up"]), json!(["mini", "up"]), json!(["outline", "up"])];
        let found = |variant: &str, q: &str| matching(&icons, variant, q).into_iter().map(|icon| part(icon, 0)).collect::<Vec<_>>();
        assert_eq!(found("all", "up"), ["mini", "outline", "outline"]);
        assert_eq!(found("mini", ""), ["mini"]);
        assert!(found("all", "вверх").is_empty());
    }
}
