//! A name spelled with NASA's Landsat pictures of places that look like letters.
use crate::shared;
use image::{imageops, DynamicImage, Rgba, RgbaImage};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use tokio::task::JoinSet;

const SITE: &str = "https://science.nasa.gov/specials/your-name-in-landsat";
const STORE: &str = "history";
const MOST_LETTERS: usize = 16;
const MOST_ENTRIES: usize = 100;
const MOST_SPACING: u32 = 500;
/// Pictures in one history view, in bytes; the app draws at most 2 MB.
const HISTORY_PICTURES: usize = 1_400_000;

// ---------------------------------------------------------------- places

/// The value of `name="..."` in the site's script.
fn assigned(text: &str, name: &str) -> String {
    let inner = || {
        let start = text.find(&format!("{name}=\""))? + name.len() + 2;
        let mut out = String::new();
        let mut chars = text.get(start..)?.chars();
        while let Some(c) = chars.next().filter(|_| out.len() < 500) {
            match c {
                '"' => return Some(out),
                '\\' => out.extend(chars.next()),
                c => out.push(c),
            }
        }
        None
    };
    ui::clean_line(&inner().unwrap_or_default(), 500)
}

/// Which pictures exist, and the place, link and coordinates of each, from the site's own script.
fn places(script: &str) -> Value {
    let mut found = serde_json::Map::new();
    for part in script.split("\"==").collect::<Vec<_>>().windows(2) {
        let Some((_, id)) = part[0].rsplit_once('"') else { continue };
        let plain = id.split_once('_').is_some_and(|(letter, number)| {
            letter.len() == 1 && letter.bytes().all(|b| b.is_ascii_lowercase()) && (1..=2).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())
        });
        if !plain {
            continue;
        }
        let link = |name: &str| web::safe_link(&assigned(part[1], name)).filter(|link| !link.contains("//none.com"));
        let place = json!({
            "title": assigned(part[1], "locationTitle.innerHTML"),
            "link": link("locationTitle.href"),
            "coordinates": assigned(part[1], "locationCoordinates.innerHTML"),
            "map": link("locationCoordinates.href"),
        });
        found.insert(id.to_owned(), place);
    }
    Value::Object(found)
}

async fn catalogue(ctx: &ExtensionContext) -> Result<Value, String> {
    let fetch = async {
        let script = web::Request::get(format!("{SITE}/assets/main.min.js")).follow().send().await?.success()?.text();
        let found = places(&script);
        if found.as_object().is_none_or(serde_json::Map::is_empty) { Err("The NASA page has changed its format".into()) } else { Ok(found) }
    };
    Ok(shared::cached(ctx, "places", 14 * 86_400, false, fetch).await?.data)
}

// ---------------------------------------------------------------- layout

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Letter(String),
    Space,
}

/// Latin letters in lower case with single spaces between words.
fn normal(name: &str) -> String {
    let kept: String = name.chars().filter(|c| c.is_ascii_alphabetic() || c.is_whitespace()).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn letters(name: &str) -> usize {
    normal(name).chars().filter(|c| *c != ' ').count()
}

/// The picture for every letter. The same name and `turn` always give the same pictures.
fn choose(name: &str, places: &Value, turn: usize) -> Result<Vec<Cell>, String> {
    let mut counts: BTreeMap<char, Vec<&String>> = BTreeMap::new();
    for id in places.as_object().into_iter().flatten().map(|(id, _)| id) {
        if let Some(letter) = id.chars().next() {
            counts.entry(letter).or_default().push(id);
        }
    }
    let mut position = 0;
    let mut cells = vec![];
    for letter in normal(name).chars() {
        if letter == ' ' {
            cells.push(Cell::Space);
            continue;
        }
        let ids = counts.get(&letter).filter(|ids| !ids.is_empty()).ok_or_else(|| format!("NASA has no picture for the letter {letter}"))?;
        let id = ids.get((position + letter as usize + turn) % ids.len()).ok_or("No picture")?;
        cells.push(Cell::Letter((*id).clone()));
        position += 1;
    }
    Ok(cells)
}

fn tiles(cells: &[Cell]) -> Vec<String> {
    let ids = cells.iter().filter_map(|cell| match cell {
        Cell::Letter(id) => Some(id.clone()),
        Cell::Space => None,
    });
    ids.collect()
}

/// One row, or two halves when the name is longer than four letters.
fn rows(cells: &[Cell]) -> Vec<Vec<Cell>> {
    let total = tiles(cells).len();
    if total <= 4 {
        return vec![cells.to_vec()];
    }
    let mut seen = 0;
    let split = cells.iter().position(|cell| {
        seen += usize::from(*cell != Cell::Space);
        seen > total.div_ceil(2)
    });
    let (first, second) = cells.split_at(split.unwrap_or(cells.len()));
    let trimmed = |row: &[Cell]| {
        let end = row.iter().rposition(|cell| *cell != Cell::Space).map_or(0, |n| n + 1);
        row[..end].to_vec()
    };
    vec![trimmed(first), trimmed(second)]
}

/// Draws the rows on a transparent sheet. `spacing` is the gap between letters.
fn draw(rows: &[Vec<Cell>], pictures: &HashMap<String, RgbaImage>, spacing: Option<u32>) -> Result<DynamicImage, String> {
    let (width, height) = pictures.values().next().map(|p| p.dimensions()).ok_or("There is nothing to draw")?;
    let part = |of: u32, percent: u32| (of * percent).div_ceil(100);
    let gap = spacing.unwrap_or(part(width, 10)).min(MOST_SPACING);
    let (space, between) = (part(width, 35), part(height, 6));
    let size = |cell: &Cell| if *cell == Cell::Space { space } else { width };
    let length = |row: &Vec<Cell>| row.iter().map(size).sum::<u32>() + gap * (row.len().max(1) as u32 - 1);
    let full = rows.iter().map(length).max().unwrap_or(1).max(1);
    let tall = (rows.len() as u32 * (height + between)).saturating_sub(between);
    let mut sheet = RgbaImage::from_pixel(full, tall.max(1), Rgba([255, 255, 255, 0]));
    for (index, row) in rows.iter().enumerate() {
        let mut x = (full - length(row)) / 2;
        let y = index as u32 * (height + between);
        for cell in row {
            if let Cell::Letter(id) = cell {
                let picture = pictures.get(id).ok_or("A picture is missing")?;
                imageops::replace(&mut sheet, picture, i64::from(x), i64::from(y));
            }
            x += size(cell) + gap;
        }
    }
    Ok(DynamicImage::ImageRgba8(sheet))
}

// ---------------------------------------------------------------- creating

fn files(folder: &Path, id: &str) -> [PathBuf; 2] {
    [folder.join(format!("{id}.png")), folder.join(format!("{id}.jpg"))]
}

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("generations")
}

/// The pictures of all letters, all in the size of the first one.
async fn pictures(ctx: &ExtensionContext, ids: &[String]) -> Result<HashMap<String, RgbaImage>, String> {
    let mut wanted = ids.to_vec();
    wanted.sort();
    wanted.dedup();
    let mut work = JoinSet::new();
    for id in wanted {
        let path = ctx.paths.data_dir.join("letters").join(format!("{id}.jpg"));
        work.spawn(async move {
            let saved = path.clone();
            let bytes = match shared::blocking(move || shared::read(&saved)).await {
                Ok(bytes) => bytes,
                Err(_) => {
                    let bytes = shared::picture(&format!("{SITE}/images/{id}.jpg")).await?;
                    let copy = bytes.clone();
                    let _ = shared::blocking(move || shared::write(&path, &copy)).await;
                    bytes
                }
            };
            let picture = shared::blocking(move || Ok(shared::decode(&bytes)?.to_rgba8())).await?;
            Ok::<_, String>((id, picture))
        });
    }
    let mut found = HashMap::new();
    while let Some(done) = work.join_next().await {
        let (id, picture) = done.map_err(|_| "A picture could not be loaded")??;
        found.insert(id, picture);
    }
    let size = ids.first().and_then(|id| found.get(id)).map(RgbaImage::dimensions).ok_or("There is nothing to draw")?;
    for picture in found.values_mut().filter(|picture| picture.dimensions() != size) {
        *picture = imageops::resize(picture, size.0, size.1, imageops::FilterType::Triangle);
    }
    Ok(found)
}

async fn create(ctx: &ExtensionContext, name: &str, spacing: Option<u32>, turn: usize) -> Result<Value, String> {
    let count = letters(name);
    if count == 0 {
        return Err("Enter a name with Latin letters (A to Z). NASA has no pictures of other letters.".into());
    }
    if count > MOST_LETTERS {
        return Err(format!("Enter at most {MOST_LETTERS} letters. This name has {count}."));
    }
    let places = catalogue(ctx).await?;
    let cells = choose(name, &places, turn)?;
    let ids = tiles(&cells);
    let pictures = pictures(ctx, &ids).await?;
    let id = format!("{}-{:06x}", shared::now(), shared::random(1 << 24));
    let [export, shown] = files(&folder(ctx), &id);
    shared::blocking(move || {
        shared::write(&export, &shared::png(&draw(std::slice::from_ref(&cells), &pictures, spacing)?)?)?;
        let view = draw(&rows(&cells), &pictures, spacing)?;
        let view = if view.width() > 1200 || view.height() > 1200 { view.thumbnail(1200, 1200) } else { view };
        shared::write(&shown, &shared::jpeg(&view, 85)?)
    })
    .await?;
    let details: Vec<Value> = ids
        .iter()
        .map(|id| {
            let mut place = places[id.as_str()].clone();
            place["letter"] = json!(id.chars().next().unwrap_or(' ').to_ascii_uppercase());
            place
        })
        .collect();
    let entry = json!({"id": id, "name": normal(name).to_uppercase(), "at": shared::now(), "places": details});
    let (saved, home) = (entry.clone(), folder(ctx));
    sdk::update_store(ctx, STORE, move |store| {
        let mut entries = shared::list(&store["entries"]).to_vec();
        entries.insert(0, saved);
        for old in entries.drain(MOST_ENTRIES.min(entries.len())..) {
            files(&home, ui::text(&old, "id")).iter().for_each(|file| drop(std::fs::remove_file(file)));
        }
        store["entries"] = json!(entries);
        Ok(())
    })
    .await?;
    Ok(entry)
}

/// Pixels between letters from a typed value; empty means the usual gap.
fn spacing(text: &str) -> Result<Option<u32>, String> {
    match text.trim() {
        "" => Ok(None),
        text => match text.parse() {
            Ok(pixels) if pixels <= MOST_SPACING => Ok(Some(pixels)),
            _ => Err(format!("Spacing must be a whole number from 0 to {MOST_SPACING}")),
        },
    }
}

// ---------------------------------------------------------------- screens

fn place_line(place: &Value) -> String {
    let title = ui::text(place, "title");
    format!("{}: {}", ui::text(place, "letter"), if title.is_empty() { "Unknown place" } else { title })
}

fn metadata(kind: &str, entry: &Value) -> Value {
    let mut rows: Vec<Value> = shared::list(&entry["places"])
        .iter()
        .map(|place| match place["link"].as_str().or(place["map"].as_str()) {
            Some(link) => ui::node(&format!("{kind}.Metadata.Link"), json!({"title": ui::text(place, "letter"), "target": link, "text": ui::text(place, "title")}), vec![]),
            None => ui::node(&format!("{kind}.Metadata.Label"), json!({"title": ui::text(place, "letter"), "text": ui::text(place, "title")}), vec![]),
        })
        .collect();
    rows.push(ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![]));
    rows.push(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": "Source", "target": SITE, "text": "science.nasa.gov"}), vec![]));
    ui::node(&format!("{kind}.Metadata"), json!({}), rows)
}

fn entry_actions(view: &mut View, entry: &Value) -> Vec<String> {
    let id = ui::text(entry, "id");
    let lines = |make: fn(&Value) -> String| shared::list(&entry["places"]).iter().map(make).collect::<Vec<_>>().join("\n");
    let links = lines(|place| {
        let link = place["link"].as_str().or(place["map"].as_str()).unwrap_or_default();
        format!("{} {link}", place_line(place)).trim_end().to_owned()
    });
    let coordinates = lines(|place| {
        let map = place["map"].as_str().map(|map| format!(" ({map})")).unwrap_or_default();
        format!("{} {}{map}", place_line(place), ui::text(place, "coordinates"))
    });
    vec![
        view.action("Copy Image", "copy-image", id),
        view.action("Paste Image to Active App", "paste", id),
        view.action("Save to Downloads", "save", id),
        view.action("Copy Links", "copy", links),
        view.action("Copy Coordinates", "copy", coordinates),
    ]
}

fn form(state: &mut Value, problem: Option<&str>) -> Value {
    state["screen"] = json!("form");
    let mut view = View::default();
    let mut ids = vec![view.submit("Generate", "generate", Value::Null)];
    ids.push(view.action("Show History", "history", Value::Null));
    ids.push(view.action("Open Original Website", "open", SITE));
    let mut fields = vec![
        ui::node("Form.TextField", json!({"id": "name", "title": "Name", "placeholder": "Up to 16 letters, A to Z", "value": ui::text(state, "name")}), vec![]),
        ui::node("Form.TextField", json!({"id": "spacing", "title": "Spacing", "placeholder": "Pixels between letters (optional)", "value": ui::text(state, "spacing")}), vec![]),
    ];
    if let Some(problem) = problem {
        fields.insert(0, ui::node("Form.Description", json!({"text": problem}), vec![]));
    }
    shared::finish(view, state, "Your Name in Landsat", ui::node("Form", json!({"actionIds": ids}), fields))
}

async fn result(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let entry = state["entry"].clone();
    let [_, shown] = files(&folder(ctx), ui::text(&entry, "id"));
    let picture = shared::blocking(move || shared::read(&shown)).await?;
    let mut view = View::default();
    let mut ids = entry_actions(&mut view, &entry);
    let name = ui::text(&entry, "name");
    let mut props = json!({"markdown": format!("![{}]({})", ui::escape_markdown(name), shared::data_uri(&picture))});
    if state["screen"] == "entry" {
        ids.push(view.action("Back to History", "history", Value::Null));
        props["backActionId"] = json!(view.callback("history", Value::Null));
    } else {
        ids.insert(2, view.action("Regenerate with Other Places", "again", Value::Null));
        ids.push(view.action("Edit Name", "edit", Value::Null));
        ids.push(view.action("Show History", "history", Value::Null));
    }
    ids.push(view.action("Open Original Website", "open", SITE));
    props["actionIds"] = json!(ids);
    let mut root = ui::node("Detail", props, vec![]);
    root["metadata"] = metadata("Detail", &entry);
    Ok(shared::finish(view, state, &format!("Landsat: {name}"), root))
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("history");
    let saved = sdk::read_store(ctx, STORE).await?;
    let entries = shared::list(&saved["entries"]);
    let home = folder(ctx);
    let paths = entries.iter().map(|entry| files(&home, ui::text(entry, "id"))[1].clone()).collect();
    let pictures = shared::previews(ctx, paths, 300).await?;
    let mut view = View::default();
    let mut left = HISTORY_PICTURES;
    let mut rows = vec![];
    for (entry, picture) in entries.iter().zip(pictures) {
        let mut ids = vec![view.action("View", "view", ui::text(entry, "id"))];
        ids.extend(entry_actions(&mut view, entry));
        ids.push(view.action("Remove from History", "remove", ui::text(entry, "id")));
        ids.push(view.action("Clear All", "clear", Value::Null));
        ids.push(view.action("Generate Another Name", "edit", Value::Null));
        ids.push(view.action("Open Original Website", "open", SITE));
        let markdown = match picture {
            Some(picture) if picture.len() <= left => {
                left -= picture.len();
                format!("![{}]({picture})", ui::escape_markdown(ui::text(entry, "name")))
            }
            Some(_) => "Choose View to see this picture.".into(),
            None => "The picture file is missing.".into(),
        };
        let when = shared::relative(entry["at"].as_i64().unwrap_or_default(), shared::now());
        let mut row = ui::list_item(ui::text(entry, "id"), ui::text(entry, "name"), &when, None, ids);
        let mut detail = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
        detail["metadata"] = metadata("List.Item.Detail", entry);
        row["children"] = json!([detail]);
        rows.push(row);
    }
    let showing = !rows.is_empty();
    if rows.is_empty() {
        let ids = [view.action("Generate Name", "edit", Value::Null), view.action("Open Original Website", "open", SITE)];
        rows.push(ui::empty("List.EmptyView", "No pictures yet", "Names you generate are kept here.", &ids));
    }
    let root = ui::node("List", json!({"isShowingDetail": showing, "searchBarPlaceholder": "Search history"}), rows);
    Ok(shared::finish(view, state, "Landsat History", root))
}

async fn generate(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let turn = state["turn"].as_u64().unwrap_or_default() as usize;
    let gap = match spacing(ui::text(state, "spacing")) {
        Ok(gap) => gap,
        Err(reason) => return Ok(form(state, Some(&reason))),
    };
    let name = ui::text(state, "name").to_owned();
    match create(ctx, &name, gap, turn).await {
        Ok(entry) => {
            state["entry"] = entry;
            state["screen"] = json!("result");
            result(ctx, state).await
        }
        // The form keeps what was typed, so sending it again is the retry.
        Err(reason) => Ok(form(state, Some(&reason))),
    }
}

async fn forget(ctx: &ExtensionContext, only: Option<String>) -> Result<(), String> {
    let home = folder(ctx);
    sdk::update_store(ctx, STORE, move |store| {
        let entries = shared::list(&store["entries"]).to_vec();
        let (gone, kept): (Vec<Value>, Vec<Value>) = entries.into_iter().partition(|e| only.as_ref().is_none_or(|id| e["id"] == id.as_str()));
        store["entries"] = json!(kept);
        for entry in gone {
            files(&home, ui::text(&entry, "id")).iter().for_each(|file| drop(std::fs::remove_file(file)));
        }
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::common(ctx, &verb, &data).await {
        return done;
    }
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "generate" => {
            let form = &payload["formValues"];
            state["name"] = json!(ui::clean_line(ui::text(form, "name"), 200));
            state["spacing"] = json!(ui::clean_line(ui::text(form, "spacing"), 20));
            state["turn"] = json!(0);
            generate(ctx, state).await
        }
        "again" => {
            state["turn"] = json!(state["turn"].as_u64().unwrap_or_default() + 1);
            generate(ctx, state).await
        }
        "edit" => Ok(form(state, None)),
        "history" => history(ctx, state).await,
        "view" => {
            let saved = sdk::read_store(ctx, STORE).await?;
            let entry = shared::list(&saved["entries"]).iter().find(|entry| entry["id"] == id.as_str()).cloned();
            state["entry"] = entry.ok_or("That picture is no longer in the history")?;
            state["screen"] = json!("entry");
            result(ctx, state).await
        }
        "copy-image" | "paste" | "save" => {
            let [export, _] = files(&folder(ctx), &shared::safe_stem(&id));
            let bytes = shared::blocking(move || shared::read(&export)).await?;
            if verb == "save" {
                let saved = sdk::read_store(ctx, STORE).await?;
                let entry = shared::list(&saved["entries"]).iter().find(|entry| entry["id"] == id.as_str());
                let path = shared::save_picture("", entry.map_or("landsat", |entry| ui::text(entry, "name")), bytes).await?;
                return Ok(ui::toast("Image saved", &path.to_string_lossy(), true));
            }
            let notice = shared::copy_picture(ctx, bytes).await?;
            if verb == "copy-image" {
                return Ok(ui::hud(notice));
            }
            ui::checked(ctx.host("host.clipboard.paste", json!({})).await?, "Tezbar could not paste into the active app")?;
            Ok(sdk::unchanged())
        }
        "remove" => {
            if !shared::confirm(ctx, "Remove this picture?", "The saved picture is deleted from the history.", "Remove").await? {
                return Ok(sdk::unchanged());
            }
            forget(ctx, Some(id)).await?;
            history(ctx, state).await
        }
        "clear" => {
            if !shared::confirm(ctx, "Clear all history?", "Every saved picture is deleted.", "Clear All").await? {
                return Ok(sdk::unchanged());
            }
            forget(ctx, None).await?;
            history(ctx, state).await
        }
        _ => match ui::text(state, "screen") {
            "history" => history(ctx, state).await,
            "result" | "entry" => result(ctx, state).await,
            _ => Ok(form(state, None)),
        },
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("generate-name", "extension:run-command") => {
            let given = &payload["argumentValues"];
            *state = json!({
                "name": ui::clean_line(ui::text(given, "name"), 200),
                "spacing": ui::clean_line(ui::text(given, "spacing"), 20),
                "turn": 0,
            });
            if ui::text(state, "name").is_empty() { Ok(form(state, None)) } else { generate(ctx, state).await }
        }
        ("show-history", "extension:run-command") => {
            *state = json!({});
            history(ctx, state).await
        }
        (_, "extension:invoke-action") => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(text: &str) -> Vec<Cell> {
        text.chars().map(|c| if c == ' ' { Cell::Space } else { Cell::Letter(c.to_string()) }).collect()
    }

    #[test]
    fn places_come_from_the_script() {
        let script = r#"x;"a_0"==x.alt&&(locationTitle.innerHTML="Hickman, \"Ky\"",locationTitle.href="https://go.nasa.gov/1",locationCoordinates.innerHTML="36°35'20.8 N",locationCoordinates.href="https://maps.x/1"),"a_1"==x.alt&&(locationTitle.innerHTML="Озеро",locationTitle.href="https://none.com"),"zz"==y,"a_123"==y,"b_"==y"#;
        let found = places(script);
        assert_eq!(found.as_object().unwrap().len(), 2);
        assert_eq!(found["a_0"], json!({"title": "Hickman, \"Ky\"", "link": "https://go.nasa.gov/1", "coordinates": "36°35'20.8 N", "map": "https://maps.x/1"}));
        assert_eq!((&found["a_1"]["title"], &found["a_1"]["link"]), (&json!("Озеро"), &Value::Null));
        for broken in ["", "\"a_0\"==", "\"a_0\"==locationTitle.innerHTML=\"open", "\"==\"=="] {
            places(broken);
        }
    }

    #[test]
    fn names_keep_only_latin_letters() {
        assert_eq!(normal("  Ada-Мария  O'Neil 🌍 "), "ada oneil");
        assert_eq!((letters("Жанна"), letters("a b c")), (0, 3));
        let known = json!({"a_0": {}, "a_1": {}, "b_0": {}});
        let first = choose("ab a", &known, 0).unwrap();
        assert_eq!(first, choose("AB  A", &known, 0).unwrap());
        assert_eq!((first.len(), &first[2]), (4, &Cell::Space));
        assert_ne!(first[0], choose("ab a", &known, 1).unwrap()[0]);
        assert!(choose("abc", &known, 0).unwrap_err().contains('c'));
    }

    #[test]
    fn long_names_take_two_rows() {
        let shape = |text: &str| rows(&cells(text)).iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(shape("abcd"), [4]);
        assert_eq!(shape("abcde"), [3, 2]);
        assert_eq!(shape("abc defg"), [3 + 2, 3]);
        assert_eq!(shape("abc def"), [3, 3]);
    }

    #[test]
    fn the_sheet_has_the_right_size() {
        let picture = RgbaImage::from_pixel(100, 200, Rgba([1, 2, 3, 255]));
        let pictures: HashMap<String, RgbaImage> = ["a", "b"].map(|id| (id.to_owned(), picture.clone())).into();
        let size = |rows: &[&str], gap: Option<u32>| {
            let rows: Vec<Vec<Cell>> = rows.iter().map(|row| cells(row)).collect();
            let sheet = draw(&rows, &pictures, gap).unwrap();
            (sheet.width(), sheet.height())
        };
        assert_eq!(size(&["ab"], None), (210, 200));
        assert_eq!(size(&["a b"], Some(0)), (235, 200));
        assert_eq!(size(&["ab", "a"], Some(5)), (205, 412));
        assert!(draw(&[cells("x")], &pictures, None).is_err() && draw(&[], &HashMap::new(), None).is_err());
    }

    #[test]
    fn spacing_is_checked() {
        assert_eq!((spacing(""), spacing(" 12 ")), (Ok(None), Ok(Some(12))));
        for bad in ["-1", "501", "wide", "9999999999999"] {
            assert!(spacing(bad).is_err(), "{bad}");
        }
    }
}
