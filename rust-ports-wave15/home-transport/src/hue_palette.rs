//! Palettes from hue-palette.com: browse them, generate new ones and keep a history.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const LIST: &str = "https://raw.githubusercontent.com/ridemountainpig/hue/refs/heads/main/public/hue.json";
const SITE: &str = "https://www.hue-palette.com";
const SERVICE: &str = "Hue Palette";
const STORE: &str = "history";
const MOST: usize = 300;

struct Hues {
    command: String,
}

// ---------------------------------------------------------------- colours

/// "#F80" or "ff8800" as "ff8800".
fn hex(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_start_matches('#').to_lowercase();
    if !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match raw.len() {
        3 => Some(raw.chars().flat_map(|c| [c, c]).collect()),
        6 => Some(raw),
        _ => None,
    }
}

fn is_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 14 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ')
}

/// Shades as [["50", "#eeffff"], …], from light numbers to high ones. JSON objects sort 50 after 500.
fn shades(raw: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(u32, String)> = raw
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(level, color)| Some((level.parse().ok()?, format!("#{}", hex(color.as_str()?)?))))
        .collect();
    found.sort();
    found.truncate(20);
    found.into_iter().map(|(level, color)| (level.to_string(), color)).collect()
}

fn pairs(value: &Value) -> Vec<(&str, &str)> {
    kit::array(value).iter().filter_map(|pair| Some((pair[0].as_str()?, pair[1].as_str()?))).collect()
}

/// The name as Tailwind can use it.
fn token(name: &str) -> String {
    name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect()
}

fn tailwind4(name: &str, shades: &[(&str, &str)]) -> String {
    let lines: String = shades.iter().map(|(level, color)| format!("  --color-{}-{level}: {color};\n", token(name))).collect();
    format!("@theme {{\n{lines}}}")
}

fn tailwind3(name: &str, shades: &[(&str, &str)]) -> String {
    let lines: Vec<String> = shades.iter().map(|(level, color)| format!("  {level}: \"{color}\"")).collect();
    format!("\"{}\": {{\n{}\n}}", token(name), lines.join(",\n"))
}

/// A few stripes as the picture of a palette.
fn stripes(shades: &[(&str, &str)]) -> Value {
    let chosen: Vec<&str> = shades.iter().step_by(shades.len().div_ceil(5).max(1)).map(|(_, color)| *color).collect();
    if chosen.is_empty() {
        return kit::icon("circle", "gray");
    }
    let wide = 60 / chosen.len();
    let bars: String = chosen.iter().enumerate().map(|(index, color)| format!(r##"<rect x="{}" width="{wide}" height="60" fill="{color}"/>"##, index * wide)).collect();
    json!({"source": kit::svg(&format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60" viewBox="0 0 60 60">{bars}</svg>"##))})
}

/// A made-up word such as "lomira".
fn random_name(seed: &[u8]) -> String {
    let (first, second) = (b"bdfgklmnprstvz", b"aeiou");
    let mut name = String::new();
    for pair in seed.as_chunks::<2>().0 {
        name.push(first[usize::from(pair[0]) % first.len()] as char);
        name.push(second[usize::from(pair[1]) % second.len()] as char);
    }
    name
}

/// Where the website shows this palette. A generated one is described by its two ends.
fn page_of(name: &str, shades: &[(&str, &str)], generated: bool) -> String {
    let ends = shades.first().zip(shades.last()).filter(|_| generated);
    ends.map_or_else(
        || format!("{SITE}/{}", encode_component(name)),
        |((_, first), (_, last))| format!("{SITE}/hue/{}/{}-{}", encode_component(name), first.trim_start_matches('#'), last.trim_start_matches('#')),
    )
}

// ---------------------------------------------------------------- history

/// Starred palettes first, then the newest.
fn sorted(store: &Value) -> Vec<Value> {
    let mut records = kit::array(&store["records"]).to_vec();
    records.sort_by_key(|record| (record["star"] != true, std::cmp::Reverse(record["at"].as_i64().unwrap_or(0))));
    records
}

/// Adds a palette and drops the oldest ones without a star when the history is full.
fn remember(store: &mut Value, record: Value) {
    let mut records = sorted(store);
    records.push(record);
    let full = json!({"records": records});
    let mut records = sorted(&full);
    records.truncate(MOST);
    store["records"] = Value::Array(records);
}

// ---------------------------------------------------------------- screens

fn palette(screen: &Value, view: &mut View) -> Page {
    let name = text(screen, "name");
    let shades = pairs(&screen["shades"]);
    let page = view.action("Open in Browser", "open", page_of(name, &shades, screen["generated"] == true));
    let four = kit::copy(view, "Copy Tailwind 4 Theme", &tailwind4(name, &shades), "Theme Copied");
    let three = kit::copy(view, "Copy Tailwind 3 Colors", &tailwind3(name, &shades), "Colors Copied");
    let items = shades
        .iter()
        .map(|(level, color)| {
            let copy = kit::copy(view, "Copy Color", color, "Color Copied");
            ui::node("Grid.Item", json!({
                "id": format!("shade-{level}"), "title": color, "subtitle": level, "content": {"color": color},
                "actionIds": [copy, four, three, page],
            }), vec![])
        })
        .collect();
    let section = ui::node("Grid.Section", json!({"title": name}), items);
    Page::new(name, ui::node("Grid", json!({"columns": 5, "searchBarPlaceholder": "Filter colors"}), vec![section]))
}

fn rows(screen: &Value, history: bool, view: &mut View) -> Vec<Value> {
    kit::array(&screen["rows"])
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let (name, shades) = (text(row, "name"), pairs(&row["shades"]));
            let shown = json!({"kind": "palette", "name": name, "shades": row["shades"], "generated": history});
            let mut actions = vec![view.action("Show Palette", "push", shown)];
            let mut accessories = vec![];
            if history {
                let star = row["star"] == true;
                actions.push(view.action(if star { "Remove Star" } else { "Add Star" }, "star", text(row, "id")));
                accessories.push(if star { kit::tag("Starred", "yellow") } else { Value::Null });
            }
            actions.push(view.action("Open in Browser", "open", page_of(name, &shades, history)));
            if history {
                actions.push(kit::danger(view, "Remove from History", "remove", json!({"id": text(row, "id"), "name": name})));
            }
            accessories.extend(shades.first().zip(shades.last()).map(|((_, first), (_, last))| kit::note(format!("{first} – {last}"))));
            Row { id: &format!("palette-{index}"), title: name, icon: stripes(&shades), accessories, actions, ..Row::default() }.build()
        })
        .collect()
}

impl App for Hues {
    fn home(&self, payload: &Value) -> Value {
        match self.command.as_str() {
            "hue-generator" => {
                let argument = |name: &str| text(&payload["argumentValues"], name).trim().to_owned();
                json!({"kind": "palette", "generate": true, "name": argument("hueName"), "one": argument("hueColorOne"), "two": argument("hueColorTwo")})
            }
            "random-hue-generator" => json!({"kind": "palette", "generate": true, "random": true}),
            "hue-generate-record" => json!({"kind": "history"}),
            _ => json!({"kind": "list"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "list" => {
                let found = kit::judge(kit::read(|| Request::get(LIST)).await?, SERVICE)?;
                screen["rows"] = kit::array(&found)
                    .iter()
                    .filter_map(|hue| {
                        let (name, shades) = (kit::show(&hue["name"]), shades(&hue["tailwind_colors"]));
                        (!name.is_empty() && !shades.is_empty()).then(|| json!({"name": name, "shades": shades}))
                    })
                    .take(MOST)
                    .collect();
            }
            "history" => screen["rows"] = Value::Array(sorted(&sdk::read_store(ctx, STORE).await?)),
            _ if screen["generate"] == true && screen["shades"].is_null() => {
                if screen["random"] == true && text(screen, "name").is_empty() {
                    let mut seed = [0u8; 6];
                    getrandom::fill(&mut seed).map_err(|_| "The system gave no random number")?;
                    screen["name"] = json!(random_name(&seed));
                    screen["one"] = json!(kit::random_hex(3)?);
                    screen["two"] = json!(kit::random_hex(3)?);
                }
                let name = text(screen, "name").to_owned();
                if !is_name(&name) {
                    return Err(Fault::titled("Check the Name", "A name has 1 to 14 characters: English letters, digits and spaces."));
                }
                let (Some(one), Some(two)) = (hex(text(screen, "one")), hex(text(screen, "two"))) else {
                    return Err(Fault::titled("Check the Colors", "Enter two colors as 3 or 6 hexadecimal digits, such as ff8800."));
                };
                let url = format!("{SITE}/api/hue-generator?hueColor={one}-{two}");
                let found = kit::judge(kit::read(|| Request::get(url.as_str())).await?, SERVICE)?;
                let shades = shades(&found["tailwind_colors"]);
                if shades.is_empty() {
                    return Err(Fault::titled("No Palette", "Hue Palette sent no colors. Try again later."));
                }
                screen["shades"] = json!(shades);
                screen["generated"] = json!(true);
                // The palette is there now, so a refresh does not add it to the history again.
                let record = json!({"id": kit::random_hex(8)?, "name": name, "shades": shades, "star": false, "at": chrono::Utc::now().timestamp_millis()});
                sdk::update_store(ctx, STORE, move |store| {
                    remember(store, record);
                    Ok(())
                })
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        if kind == "palette" {
            return palette(screen, view);
        }
        let history = kind == "history";
        let refresh = kit::refresh(view);
        let rows = rows(screen, history, view);
        let (title, nothing, why) = if history {
            ("Palette History", "No Palettes Yet", "Palettes you generate are kept here.")
        } else {
            ("Hue Palettes", "No Palettes", "Hue Palette sent an empty list.")
        };
        let children = if rows.is_empty() { vec![ui::empty("List.EmptyView", nothing, why, &[refresh])] } else { rows };
        Page::new(title, kit::list(children, json!({"searchBarPlaceholder": "Filter palettes"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let id = data.as_str().or(data["id"].as_str()).unwrap_or_default().to_owned();
        match verb {
            "star" => {
                sdk::update_store(ctx, STORE, move |store| {
                    for record in store["records"].as_array_mut().into_iter().flatten().filter(|record| record["id"] == *id) {
                        record["star"] = json!(record["star"] != true);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            "remove" => {
                if !kit::confirm(ctx, &format!("Remove “{}”?", text(&data, "name")), "The palette is deleted from your history.", "Remove").await? {
                    return Ok(After::Stay);
                }
                sdk::update_store(ctx, STORE, move |store| {
                    if let Some(records) = store["records"].as_array_mut() {
                        records.retain(|record| record["id"] != *id);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Palette Removed".into(), text(&data, "name").into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Hues { command: command.to_owned() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_and_names_are_checked() {
        assert_eq!((hex(" #F80 "), hex("Ff8800")), (Some("ff8800".into()), Some("ff8800".into())));
        for bad in ["", "#", "12345", "gggggg", "цвет", "🎨"] {
            assert_eq!(hex(bad), None, "{bad}");
        }
        assert!(is_name("Sea 2") && !is_name("  ") && !is_name("Море") && !is_name("abcdefghijklmno") && !is_name("a/b"));
    }

    #[test]
    fn shades_are_in_numeric_order() {
        let raw = json!({"900": "#000000", "50": "#ffffff", "100": "#EEE", "x": "#111111", "200": "red;}"});
        let found = shades(&raw);
        assert_eq!(found, [("50".into(), "#ffffff".to_owned()), ("100".into(), "#eeeeee".into()), ("900".to_owned(), "#000000".into())]);
        let kept = json!(found);
        let pairs = pairs(&kept);
        assert_eq!(tailwind4("Sea 2", &pairs[..1]), "@theme {\n  --color-sea_2-50: #ffffff;\n}");
        assert_eq!(tailwind3("Sea 2", &pairs[..2]), "\"sea_2\": {\n  50: \"#ffffff\",\n  100: \"#eeeeee\"\n}");
        assert_eq!(page_of("Sea 2", &pairs, true), "https://www.hue-palette.com/hue/Sea%202/ffffff-000000");
        assert_eq!(page_of("8008", &pairs, false), "https://www.hue-palette.com/8008");
    }

    #[test]
    fn random_names_are_valid() {
        assert_eq!(random_name(&[0, 0, 1, 1, 255, 255]).len(), 6);
        assert!(is_name(&random_name(&[7, 200, 9, 13, 250, 1])));
    }

    #[test]
    fn stars_stay_when_the_history_is_full() {
        let mut store = json!({"records": [{"id": "old", "star": true, "at": 1}]});
        for at in 2..(MOST as i64 + 10) {
            remember(&mut store, json!({"id": at.to_string(), "at": at, "star": false}));
        }
        let records = kit::array(&store["records"]);
        assert_eq!((records.len(), &records[0]["id"], &records[1]["id"]), (MOST, &json!("old"), &json!((MOST + 9).to_string())));
    }
}
