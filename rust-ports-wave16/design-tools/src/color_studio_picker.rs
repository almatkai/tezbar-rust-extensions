//! Color Studio Picker: Automattic's palette, read from the Color Studio repository.
use crate::{
    color,
    shared::{self, Catalog, Draw, Step},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Color Studio";
const SOURCE: &str = "https://raw.githubusercontent.com/Automattic/color-studio/trunk/dist/colors.meta.json";

static COLORS: Catalog = Catalog::new("colors");

/// `[palette, name, hex]` for each colour, in the order of the source. Entries such as "Blue"
/// without a number repeat another colour and are left out.
fn parse(source: &Value) -> Vec<Value> {
    let entry = |color: &Value| {
        let name = ui::text(color, "name");
        let hex = color::hex(color::parse_hex(ui::text(color, "value"))?);
        let palette = match name.rsplit_once(' ') {
            _ if color["_meta"]["special"] == true => "Basic",
            Some((palette, step)) if step.bytes().all(|b| b.is_ascii_digit()) => palette,
            _ => return None,
        };
        Some(json!([palette, name, hex]))
    };
    shared::list(&source["colors"]).iter().flat_map(shared::list).filter_map(entry).collect()
}

async fn fetch() -> Result<Value, String> {
    let colors = parse(&web::Request::get(SOURCE).json().await?);
    if colors.is_empty() {
        return Err("The palette has changed and could not be read".into());
    }
    Ok(Value::Array(colors))
}

fn part(color: &Value, at: usize) -> &str {
    color[at].as_str().unwrap_or_default()
}

fn matches(color: &Value, query: &str) -> bool {
    let code = query.trim().trim_start_matches('#').to_lowercase();
    let whole = color::parse_hex(&code).map(color::hex);
    let hex = part(color, 2);
    (!code.is_empty() && hex.contains(&code)) || whole.as_deref() == Some(hex) || shared::has_words(&part(color, 1).to_lowercase(), query)
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let loaded = match COLORS.load(ctx, 7 * 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let top = shared::top(state);
    let (query, chosen) = (ui::text(top, "q"), ui::text(top, "palette"));
    let mut view = ui::View::default();
    let mut palettes: Vec<&str> = Vec::new();
    let mut sections: Vec<(&str, Vec<Value>)> = Vec::new();
    for entry in shared::list(&loaded.data) {
        let (palette, name, hex) = (part(entry, 0), part(entry, 1), part(entry, 2));
        if !palettes.contains(&palette) {
            palettes.push(palette);
        }
        if !(chosen.is_empty() || chosen == palette) || !matches(entry, query) {
            continue;
        }
        let Some(rgb) = color::parse_hex(hex) else { continue };
        let actions = vec![
            view.action("Copy Color", "copy-color", json!({"hex": hex, "name": name})),
            view.action("Copy Name", "copy", name),
        ];
        let mut row = ui::list_item(name, name, &hex.to_uppercase(), None, actions);
        row["props"]["icon"] = color::dot(rgb, 1.0);
        match sections.last_mut().filter(|(last, _)| *last == palette) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((palette, vec![row])),
        }
    }
    let mut children: Vec<_> = sections.into_iter().map(|(palette, rows)| ui::section(palette, rows)).collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No colors found", "Search by name or by hex code", &[]));
    }
    let mut props = shared::searchable(state, "Filter by name or hex code");
    let options = std::iter::once(("", "All Palettes")).chain(palettes.into_iter().map(|name| (name, name)));
    props["searchBarAccessory"] = view.dropdown("Palette", chosen, "palette", options);
    draw.reply(shared::finish_loaded(view, state, TITLE, ui::node("List", props, children)), loaded.stale.as_deref())
}

/// The argument, or else a selected hex code.
async fn first(ctx: &ExtensionContext, payload: &Value) -> Value {
    let argument = ui::clean_line(ui::text(&payload["argumentValues"], "color"), 200);
    if !argument.is_empty() {
        return json!({"q": argument});
    }
    let selected = shared::selection(ctx).await;
    let selected = selected.trim();
    json!({"q": if color::parse_hex(selected).is_some() { selected } else { "" }})
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let start = if op == "extension:run-command" { first(ctx, payload).await } else { Value::Null };
    let draw = match shared::step(ctx, op, payload, state, start).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => {
            if verb == "copy-color" {
                let (hex, name) = (ui::text(&data, "hex"), ui::text(&data, "name"));
                return ui::copy_text(ctx, hex, &format!("Copied {} ({name})", hex.to_uppercase())).await;
            }
            if verb == "palette" {
                shared::pick(state, "palette", ui::text(&payload["formValues"], "value"));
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
    fn the_palette_keeps_its_order_without_repeats() {
        let source = json!({"colors": [
            [{"name": "White", "value": "#fff", "_meta": {"special": true}}],
            [{"name": "WordPress Blue 5", "value": "#F7F8FE", "_meta": {"baseName": "Blue", "alias": true}},
             {"name": "WordPress Blue", "value": "#3858e9", "_meta": {"alias": true}},
             {"name": "Broken 5", "value": "blue"}, null],
        ]});
        assert_eq!(parse(&source), [json!(["Basic", "White", "#ffffff"]), json!(["WordPress Blue", "WordPress Blue 5", "#f7f8fe"])]);
        assert!(parse(&json!("<html>")).is_empty());
    }

    #[test]
    fn colors_are_found_by_name_and_code() {
        let white = json!(["Basic", "White", "#ffffff"]);
        assert!(["", "whi", "#fff", "FFFFFF", "#FF"].iter().all(|q| matches(&white, q)));
        assert!(!["blue", "#000", "бел", "🎨"].iter().any(|q| matches(&white, q)));
    }
}
