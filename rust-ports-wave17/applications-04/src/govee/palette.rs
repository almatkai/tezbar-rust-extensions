//! Grids for choosing a brightness, a white, one colour or several.
use super::colors::{self, Rgb, MOST_BANDS};
use crate::kit::{self, array, text, View};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

pub const AMOUNTS: [(&str, &str); 6] = [("16", "16 colors"), ("32", "32 colors"), ("64", "64 colors"), ("128", "128 colors"), ("256", "256 colors"), ("360", "360 colors")];

fn grid(sections: Vec<Value>, placeholder: &str, screen: &Value) -> Value {
    ui::node("Grid", json!({"columns": 8, "aspectRatio": "16/9", "searchBarPlaceholder": placeholder, "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query")}), sections)
}

fn section(title: &str, subtitle: &str, tiles: Vec<Value>) -> Value {
    ui::node("Grid.Section", json!({"title": title, "subtitle": subtitle}), tiles)
}

pub fn brightness(screen: &Value, view: &mut View) -> Value {
    let query = text(screen, "query").trim().trim_end_matches('%').to_owned();
    let levels = (0..=20).rev().map(|step| step * 5).filter(|level: &u32| level.to_string().starts_with(&query));
    let tiles: Vec<Value> = levels
        .map(|level| {
            let grey = f64::from(level) * 2.55;
            let action = view.action("Set Brightness", "brightness", level);
            kit::tile(&format!("level-{level}"), &format!("{level}%"), "", json!({"color": colors::hex(colors::from_parts([grey; 3]))}), vec![action])
        })
        .collect();
    let children = if tiles.is_empty() { vec![ui::empty("Grid.EmptyView", "No Such Brightness", "Enter a number from 0 to 100 in steps of 5.", &[])] } else { tiles };
    grid(children, "Brightness in percent", screen)
}

/// The steps a light offers, and a typed value first.
fn temperatures(min: u64, max: u64, query: &str) -> Vec<u64> {
    let query = query.trim().trim_end_matches(['k', 'K']).trim();
    let typed = query.parse().ok().filter(|kelvin| (min..=max).contains(kelvin));
    let steps = (min.div_ceil(500)..=max / 500).map(|step| step * 500).filter(|kelvin| Some(*kelvin) != typed && kelvin.to_string().starts_with(query));
    typed.into_iter().chain(steps).collect()
}

pub fn white(screen: &Value, view: &mut View) -> Value {
    let range = &screen["light"]["white"];
    let (min, max) = (range[0].as_u64().unwrap_or(2000), range[1].as_u64().unwrap_or(9000));
    let tiles: Vec<Value> = temperatures(min, max, text(screen, "query"))
        .into_iter()
        .map(|kelvin| {
            let actions = vec![view.action("Set White", "white", json!({"kelvin": kelvin})), view.action("Test White", "white", json!({"kelvin": kelvin, "stay": true}))];
            kit::tile(&format!("white-{kelvin}"), &format!("{kelvin}K"), "", json!({"color": colors::hex(colors::white(kelvin as u32))}), actions)
        })
        .collect();
    let children = if tiles.is_empty() { vec![ui::empty("Grid.EmptyView", "No Such Temperature", &format!("This light takes {min} to {max}K."), &[])] } else { tiles };
    grid(children, &format!("Temperature, {min}–{max}K (e.g. 4200)"), screen)
}

/// How many colours can be ticked: the cloud takes fewer than the network.
pub fn most(screen: &Value) -> usize {
    let light = &screen["light"];
    if screen["kind"] != "paint" {
        12
    } else if light["paint"] == true {
        array(&light["segments"]).len()
    } else {
        MOST_BANDS.min(array(&light["segments"]).len())
    }
}

/// The colour wheel, or what the search finds, as tiles that `draw` finishes.
fn colors(screen: &Value, view: &mut View, first: Vec<Value>, mut draw: impl FnMut(&mut View, String, &str, Rgb) -> Value) -> Value {
    let query = text(screen, "query");
    let amount = screen["saved"]["palette"].as_u64().and_then(|amount| u32::try_from(amount).ok()).filter(|amount| (1..=360).contains(amount)).unwrap_or(16);
    let mut sections = first;
    if query.trim().is_empty() {
        let tiles = colors::wheel(amount).into_iter().enumerate().map(|(place, color)| draw(view, format!("wheel-{place}"), "", color)).collect();
        sections.push(section("Colors", "", tiles));
    } else {
        let found: Vec<Value> = colors::search(query).into_iter().map(|(name, color)| draw(view, format!("found-{name}"), &name, color)).collect();
        sections.push(if found.is_empty() { ui::empty("Grid.EmptyView", "No Matching Color", "Enter a code like #FFE0B0 or a word like peach.", &[]) } else { section("Results", "", found) });
    }
    let mut page = grid(sections, "Hex (#FFE0B0) or a color word (peach)", screen);
    page["props"]["searchBarAccessory"] = view.dropdown("Select Amount of Colors", &amount.to_string(), "amount", AMOUNTS.into_iter());
    page
}

fn copy(view: &mut View, code: &str) -> String {
    let id = kit::copy(view, "Copy Hex Color", code, &format!("{code} copied"));
    kit::key(view, &["cmd", "shift"], "c");
    id
}

/// One colour, for a light or for the field of a form.
pub fn color(screen: &Value, view: &mut View) -> Value {
    let for_form = screen["give"].is_string();
    colors(screen, view, vec![], |view, id, name, color| {
        let code = colors::hex(color);
        let mut actions = vec![view.action("Set Color", "color", json!({"color": code}))];
        if !for_form {
            actions.push(view.action("Test Color", "color", json!({"color": code, "stay": true})));
        }
        actions.push(copy(view, &code));
        kit::tile(&id, name, "", json!({"color": code}), actions)
    })
}

/// Several colours in an order: tags of a snapshot, or the colours for the segments of a light.
pub fn ticks(screen: &Value, view: &mut View) -> Value {
    let ticked = array(&screen["ticked"]);
    let paint = screen["kind"] == "paint";
    let mut shared = vec![];
    if paint {
        let count = if ticked.is_empty() { String::new() } else { format!(" ({})", ticked.len()) };
        shared.push(view.action(&format!("Apply as Split{count}"), "paint", false));
        kit::key(view, &["cmd"], "return");
        shared.push(view.action(&format!("Apply as Gradient{count}"), "paint", true));
        kit::key(view, &["cmd", "shift"], "return");
    } else {
        let title = match ticked.len() {
            0 => "Clear Custom Tags".to_owned(),
            1 => "Save 1 Color Tag".to_owned(),
            count => format!("Save {count} Color Tags"),
        };
        shared.push(view.action(&title, "save-tags", Value::Null));
        kit::key(view, &["cmd"], "return");
    }
    let tile = |view: &mut View, id: String, name: &str, color: Rgb| {
        let code = colors::hex(color);
        let on = ticked.iter().any(|other| *other == code);
        let mut actions = vec![view.action(if on { "Untick" } else { "Tick" }, "tick", code.clone())];
        actions.extend_from_slice(&shared);
        actions.push(copy(view, &code));
        let title = if on { format!("✓ {name}") } else { name.to_owned() };
        kit::tile(&id, title.trim(), "", json!({"color": code}), actions)
    };
    let mut first = vec![];
    let note = text(screen, "note");
    let hint = match (note, paint) {
        ("", true) => "Tick a few colors, then apply them as Split or Gradient",
        ("", false) => "Tick the colors that describe this snapshot, then save them",
        (note, _) => note,
    };
    let chosen: Vec<Value> = ticked.iter().filter_map(|code| colors::parse(code.as_str()?)).map(|color| tile(view, format!("ticked-{}", colors::hex(color)), &colors::hex(color), color)).collect();
    if chosen.is_empty() {
        // An empty section would hide the hint.
        first.push(section("Ticked", hint, vec![kit::tile("none", "Nothing Yet", "", json!({"source": "○"}), shared.clone())]));
    } else {
        first.push(section(&format!("Ticked ({})", chosen.len()), hint, chosen));
    }
    colors(screen, view, first, tile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperatures_are_offered_and_typed() {
        assert_eq!(temperatures(2700, 4100, ""), [3000, 3500, 4000]);
        assert_eq!(temperatures(2700, 6500, "4200k"), [4200]);
        assert_eq!(temperatures(2700, 6500, "4"), [4000, 4500]);
        assert_eq!(temperatures(2700, 6500, "3000"), [3000]);
        assert!(temperatures(2700, 6500, "9000").is_empty() && temperatures(2700, 6500, "warm").is_empty());
    }

    #[test]
    fn the_cloud_takes_fewer_colors() {
        let screen = |paint: bool| json!({"kind": "paint", "light": {"segments": (0..15).collect::<Vec<_>>(), "paint": paint}});
        assert_eq!((most(&screen(true)), most(&screen(false))), (15, 9));
    }

    #[test]
    fn grids_can_be_drawn_in_every_state() {
        let mut view = View::default();
        let screen = json!({"kind": "paint", "query": "", "ticked": ["#FF0000", "bad"], "light": {"segments": [0, 1]}, "saved": {"palette": 64}});
        let page = ticks(&screen, &mut view);
        assert_eq!((page["children"][0]["props"]["title"].as_str(), array(&page["children"][1]["children"]).len()), (Some("Ticked (1)"), 64));
        let tiles = |page: Value| array(&page["children"]).len();
        assert_eq!((tiles(brightness(&json!({}), &mut view)), tiles(brightness(&json!({"query": "7"}), &mut view))), (21, 2));
        assert_eq!(color(&json!({"query": "zzz"}), &mut view)["children"][0]["type"], "Grid.EmptyView");
    }
}
