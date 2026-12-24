//! MynaUI Icons: search the icon set in its line and solid styles.
//! The icons come from the `@mynaui/icons` npm package at run time.
use crate::shared::{self, Budget, Catalog, Draw, Step, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "MynaUI Icons";
const SOURCE: &str = "https://cdn.jsdelivr.net/npm/@mynaui/icons@0/meta.json";
const ISSUES: &str = "https://github.com/praveenjuge/mynaui-icons/issues";

static ICONS: Catalog = Catalog::new("icons");

/// `[name, tags, line shapes, solid shapes]` for each icon.
fn parse(source: &Value) -> Vec<Value> {
    let entry = |(name, icon): (&String, &Value)| {
        // Older versions of the package keep the shapes in a list.
        let shapes = |style: &str| icon[style].as_str().or_else(|| icon[style][0].as_str());
        let plain = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let tags = shared::strings(&icon["tags"]).join(" ").to_lowercase();
        plain.then_some(json!([name, tags, shapes("regular")?, shapes("solid")?]))
    };
    source.as_object().into_iter().flatten().filter_map(entry).collect()
}

async fn fetch() -> Result<Value, String> {
    let icons = parse(&web::Request::get(SOURCE).timeout(16).json().await?);
    if icons.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(Value::Array(icons))
}

fn part(icon: &Value, at: usize) -> &str {
    icon[at].as_str().unwrap_or_default()
}

fn drawing(icon: &Value, solid: bool) -> String {
    let look = if solid {
        "fill=\"currentColor\""
    } else {
        "fill=\"none\" stroke-width=\"1.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\" stroke=\"currentColor\""
    };
    let shapes = part(icon, if solid { 3 } else { 2 });
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" {look}>{shapes}</svg>")
}

/// `<ArrowDown />`, or `<ArrowDownSolid />`.
fn component(name: &str, solid: bool) -> String {
    let words = name.split('-').map(|word| word[..word.len().min(1)].to_uppercase() + word.get(1..).unwrap_or_default());
    format!("<{}{} />", words.collect::<String>(), if solid { "Solid" } else { "" })
}

fn matching<'a>(icons: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.replace(['-', '_'], " ");
    let name = |icon: &Value| part(icon, 0).replace('-', " ");
    let mut found: Vec<_> = icons.iter().filter(|icon| shared::has_words(&format!("{} {}", name(icon), part(icon, 1)), &query)).collect();
    if !query.trim().is_empty() {
        // Names before icons that only have the word as a tag.
        found.sort_by_key(|icon| (!shared::has_words(&name(icon), &query), shared::closeness(&name(icon), &query)));
    }
    found
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let loaded = match ICONS.load(ctx, 7 * 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let top = shared::top(state);
    let solid = top["style"] == "solid";
    let found = matching(shared::list(&loaded.data), ui::text(top, "q"));
    let window = Window::of(state, found.len());
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for icon in &found[window.start..window.end] {
        let name = part(icon, 0);
        let page = format!("https://mynaui.com/icons/{name}{}", if solid { "/solid" } else { "" });
        let actions = vec![
            view.action("Paste SVG", "paste-icon", name),
            view.action("Copy SVG", "copy-icon", name),
            view.action("Copy Component Name", "copy", component(name, solid)),
            view.action("Open in Browser", "open", page),
        ];
        let picture = budget.take(shared::picture(&drawing(icon, solid)));
        tiles.push(shared::tile(name, name, "", picture.unwrap_or_else(shared::blank), actions));
    }
    let mut props = shared::searchable(state, "Search icons");
    props["columns"] = json!(8);
    let styles = [("regular", "Regular"), ("solid", "Solid")];
    props["searchBarAccessory"] = view.dropdown("Icon style", if solid { "solid" } else { "regular" }, "style", styles.into_iter());
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        let request = view.action("Request This Icon on GitHub", "open", ISSUES);
        props["actionIds"] = json!([request]);
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another word, or request the icon on GitHub", &[request])]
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
    let first = match op {
        "extension:run-command" => json!({"style": shared::recall(ctx, "style").await}),
        _ => Value::Null,
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => {
            match verb.as_str() {
                "copy-icon" | "paste-icon" => {
                    let icons = ICONS.load(ctx, 7 * 24, false, fetch()).await?;
                    let icon = shared::list(&icons.data).iter().find(|icon| data == part(icon, 0));
                    let svg = drawing(icon.ok_or("This icon is no longer in the set")?, shared::top(state)["style"] == "solid");
                    return if verb == "copy-icon" { shared::copy(ctx, &svg).await } else { shared::paste(ctx, &svg).await };
                }
                "style" => {
                    let style = if ui::text(&payload["formValues"], "value") == "solid" { "solid" } else { "regular" };
                    shared::pick(state, "style", style);
                    shared::remember(ctx, "style", style).await;
                }
                _ => {}
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    Ok(show(ctx, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_read_in_both_styles() {
        let icons = parse(&json!({
            "arrow-down": {"tags": ["South", "below"], "regular": "<path d='M1'/>", "solid": ["<path d='M2'/>"]},
            "half": {"tags": [], "regular": "<path/>"},
            "../x": {"regular": "a", "solid": "b"},
        }));
        assert_eq!(icons, [json!(["arrow-down", "south below", "<path d='M1'/>", "<path d='M2'/>"])]);
        assert!(drawing(&icons[0], false).contains("stroke-width=\"1.5\"") && drawing(&icons[0], true).ends_with("fill=\"currentColor\"><path d='M2'/></svg>"));
        assert!(parse(&json!([1, 2])).is_empty());
    }

    #[test]
    fn names_come_before_tags() {
        let icons = [json!(["south", "arrow", "", ""]), json!(["big-arrow", "", "", ""]), json!(["arrow", "", "", ""])];
        let names = |q: &str| matching(&icons, q).into_iter().map(|icon| part(icon, 0)).collect::<Vec<_>>();
        assert_eq!(names("arrow"), ["arrow", "big-arrow", "south"]);
        assert_eq!(names("big-arrow"), ["big-arrow"]);
        assert!(names("стрелка").is_empty());
    }

    #[test]
    fn components_are_named_in_pascal_case() {
        assert_eq!([component("a-arrow-down", false), component("x", true)], ["<AArrowDown />", "<XSolid />"]);
    }
}
