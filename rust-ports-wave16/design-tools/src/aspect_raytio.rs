//! Aspect Raytio: sizes for common and own aspect ratios, and resizing with the ratio kept.
use crate::shared::{self, Draw, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod resize;

const TITLE: &str = "Aspect Raytio";
const STORE: &str = "ratios";
const RATIOS: [(f64, f64); 5] = [(16.0, 9.0), (4.0, 3.0), (1.0, 1.0), (3.0, 2.0), (21.0, 9.0)];
const DEFAULT_SIZE: f64 = 1920.0;

/// Both sides for a ratio when `size` is one of them.
fn sides(size: f64, by_height: bool, (width, height): (f64, f64)) -> (f64, f64) {
    if by_height {
        (size * width / height, size)
    } else {
        (size, size * height / width)
    }
}

struct Screen {
    size: f64,
    by_height: bool,
    portrait: bool,
    has_own: bool,
}

impl Screen {
    /// `id` is set for a ratio the user made.
    fn row(&self, view: &mut ui::View, ratio: (f64, f64), id: Option<&str>) -> Value {
        let (long, small) = (ratio.0.max(ratio.1), ratio.0.min(ratio.1));
        let ratio = if self.portrait { (small, long) } else { (long, small) };
        let name = format!("{}:{}", shared::short(ratio.0, 4), shared::short(ratio.1, 4));
        let (width, height) = sides(self.size, self.by_height, ratio);
        let (width, height) = (shared::short(width, 2), shared::short(height, 2));
        let full = format!("{width} × {height}");
        let (side, value) = if self.by_height { ("Width", &width) } else { ("Height", &height) };
        let mut actions = vec![
            view.action(&format!("Copy {side}: {value}"), "copy", value.as_str()),
            view.action(&format!("Copy Full: {full}"), "copy", full.as_str()),
        ];
        let other = if self.portrait { "Landscape" } else { "Portrait" };
        actions.push(view.action(&format!("Switch to {other}"), "turn", Value::Null));
        actions.push(view.action("Create New Ratio", "push", json!({"screen": "create"})));
        if let Some(id) = id {
            actions.push(view.action(&format!("Delete {name}"), "delete", json!({"id": id, "name": name})));
        }
        if self.has_own {
            actions.push(view.action("Delete All Custom Ratios", "delete-all", Value::Null));
        }
        let row = id.map_or_else(|| format!("default-{name}"), |id| format!("own-{id}"));
        ui::list_item(&row, &full, &name, None, actions)
    }
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> CoreResult {
    let mut view = ui::View::default();
    if shared::top(state)["screen"] == "create" {
        let ids = [view.submit("Create", "create", Value::Null)];
        let fields = vec![shared::text_field("width", "Width", "", "16"), shared::text_field("height", "Height", "", "9")];
        return Ok(shared::finish(view, state, "New Ratio", ui::node("Form", json!({"actionIds": ids}), fields)));
    }
    let own = shared::entries(ctx, STORE).await?;
    let top = shared::top(state);
    let query = ui::text(top, "q");
    let typed = if query.is_empty() { top["size"].as_f64() } else { shared::decimal(query) };
    let by_height = top["by"] == "Height";
    let size = typed.filter(|size| *size > 0.0);
    let mut props = shared::searchable(state, "Width or height");
    let portrait = top["portrait"] == true;
    let kinds = [("Width", "Based on Width"), ("Height", "Based on Height")];
    props["searchBarAccessory"] =
        view.dropdown("The size you type is the", if by_height { "Height" } else { "Width" }, "by", kinds.into_iter());
    let children = match size {
        None => vec![ui::empty("List.EmptyView", "Type a size greater than zero", "For example 1920 or 600.25", &[])],
        Some(size) => {
            let screen = Screen { size, by_height, portrait, has_own: !own.is_empty() };
            let defaults = RATIOS.iter().map(|ratio| screen.row(&mut view, *ratio, None)).collect();
            let mut sections = vec![ui::section("Defaults", defaults)];
            let own: Vec<Value> = own
                .iter()
                .filter_map(|entry| {
                    let ratio = (entry["width"].as_f64()?, entry["height"].as_f64()?);
                    Some(screen.row(&mut view, ratio, entry["id"].as_str()))
                })
                .collect();
            if !own.is_empty() {
                sections.push(ui::section("Custom", own));
            }
            sections
        }
    };
    let title = format!("{TITLE}: {}", if portrait { "Portrait" } else { "Landscape" });
    Ok(draw.reply(shared::finish(view, state, &title, ui::node("List", props, children)), None))
}

fn first(payload: &Value) -> Value {
    let argument = |name: &str| shared::decimal(ui::text(&payload["argumentValues"], name)).filter(|n| *n > 0.0);
    let (width, height) = (argument("width"), argument("height"));
    // With both sizes the width counts.
    let by = if width.is_none() && height.is_some() { "Height" } else { "Width" };
    json!({"by": by, "size": width.or(height).unwrap_or(DEFAULT_SIZE)})
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: Value) -> Result<Option<Draw>, String> {
    match verb {
        "by" => {
            let by = if ui::text(&payload["formValues"], "value") == "Height" { "Height" } else { "Width" };
            shared::set(state, "by", by);
        }
        "turn" => {
            let portrait = shared::top(state)["portrait"] == true;
            shared::set(state, "portrait", !portrait);
        }
        "create" => {
            let side = |name: &str| shared::decimal(ui::text(&payload["formValues"], name)).filter(|n| *n >= 0.0001);
            let (Some(width), Some(height)) = (side("width"), side("height")) else {
                return Err("Width and height must be numbers greater than zero, such as 16 and 9".into());
            };
            shared::add_entry(ctx, STORE, json!({"width": width, "height": height})).await?;
            shared::pop(state);
            return Ok(Some(Draw::said("Ratio saved")));
        }
        "delete" => {
            let name = ui::text(&data, "name");
            if !shared::confirm(ctx, &format!("Delete the ratio {name}?"), "Delete").await? {
                return Ok(None);
            }
            shared::remove_entries(ctx, STORE, data["id"].as_str()).await?;
            return Ok(Some(Draw::said("Ratio deleted")));
        }
        "delete-all" => {
            if !shared::confirm(ctx, "Delete all custom ratios?", "Delete All").await? {
                return Ok(None);
            }
            shared::remove_entries(ctx, STORE, None).await?;
            return Ok(Some(Draw::said("Custom ratios deleted")));
        }
        _ => {}
    }
    Ok(Some(Draw::default()))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "resize-from-dimensions" {
        return resize::handle(ctx, op, payload, state).await;
    }
    let draw = match shared::step(ctx, op, payload, state, first(payload)).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => match act(ctx, payload, state, &verb, data).await? {
            Some(draw) => draw,
            None => return Ok(sdk::unchanged()),
        },
        Step::Draw(draw) => draw,
    };
    show(ctx, state, draw).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_side_follows_the_ratio() {
        assert_eq!(sides(1920.0, false, (16.0, 9.0)), (1920.0, 1080.0));
        assert_eq!(sides(1080.0, true, (16.0, 9.0)), (1920.0, 1080.0));
        assert_eq!(sides(1080.0, false, (9.0, 16.0)), (1080.0, 1920.0));
    }

    #[test]
    fn arguments_choose_the_starting_size() {
        let start = |width: &str, height: &str| first(&json!({"argumentValues": {"width": width, "height": height}}));
        assert_eq!(start("", ""), json!({"by": "Width", "size": 1920.0}));
        assert_eq!(start("", "720"), json!({"by": "Height", "size": 720.0}));
        assert_eq!(start("800", "600"), json!({"by": "Width", "size": 800.0}));
        assert_eq!(start("много", "0"), json!({"by": "Width", "size": 1920.0}));
    }
}
