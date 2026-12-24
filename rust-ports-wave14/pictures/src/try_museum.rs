//! Museum: public domain artworks by colour, from a typed, copied or picked colour, or at random.
mod color;

use crate::shared;
use color::{hex, Lab, Rgb};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const CATALOG: &str = "https://trymuseum.com/catalog";
const MEDIA: &str = "https://media.trymuseum.com";
const STORE: &str = "museum";
const RECENT: usize = 10;
const SUGGESTED: [&str; 5] = ["#B35A43", "#D6A453", "#7E8C70", "#4B6C7C", "#59537D"];

// ---------------------------------------------------------------- catalogue

fn plain_path(text: &str) -> bool {
    (1..=300).contains(&text.len()) && !text.contains("..") && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

fn artwork(raw: &Value) -> Option<Value> {
    let (id, key) = (ui::text(raw, "id"), ui::text(&raw["image"], "key"));
    if id.is_empty() || id.len() > 100 || !plain_path(key) {
        return None;
    }
    let line = |key: &str| ui::clean_line(ui::text(raw, key), 300);
    let palette: Vec<Value> = shared::list(&raw["palette"])
        .iter()
        .take(12)
        .filter_map(|entry| Some(json!([hex(color::parse(ui::text(entry, "hex"))?), entry["share"].as_f64()?])))
        .collect();
    Some(json!({
        "id": id,
        "title": match line("title") { title if title.is_empty() => "Untitled".to_owned(), title => title },
        "artist": line("artist"),
        "date": line("date"),
        "source": web::safe_link(ui::text(raw, "sourceUrl")),
        "image": format!("{MEDIA}/{key}"),
        "palette": palette,
    }))
}

async fn download_catalog() -> Result<Value, String> {
    let manifest = web::Request::get(format!("{CATALOG}/manifest.json")).follow().json().await?;
    let mut all = vec![];
    for batch in shared::list(&manifest["batches"]).iter().take(40) {
        let file = ui::text(batch, "file");
        if !plain_path(file) {
            return Err("Museum answered in a new format".into());
        }
        let data = web::Request::get(format!("{CATALOG}/{file}")).follow().limit(12 * 1024 * 1024).timeout(20).json().await?;
        // A batch is a list, or an object that holds one.
        let rows = data.as_array().or_else(|| data.as_object()?.values().find_map(Value::as_array));
        all.extend(rows.into_iter().flatten().filter_map(artwork));
    }
    if all.is_empty() { Err("Museum answered in a new format".into()) } else { Ok(json!(all)) }
}

async fn catalog(ctx: &ExtensionContext, payload: &Value, force: bool) -> Result<shared::Cached, String> {
    let hours = ui::text(&payload["preferences"], "refreshInterval").parse::<i64>().ok().filter(|h| (1..=720).contains(h));
    shared::cached(ctx, "catalog", hours.unwrap_or(24) * 3600, force, download_catalog()).await
}

fn museum(id: &str) -> &'static str {
    match id.split(':').next().unwrap_or_default() {
        "cleveland" => "Cleveland Museum of Art",
        "nga" => "National Gallery of Art",
        "met" => "The Metropolitan Museum of Art",
        "artic" => "Art Institute of Chicago",
        "saam" => "Smithsonian American Art Museum",
        _ => "",
    }
}

/// The best artworks for a colour, and whether they really match or are only the closest ones.
fn search(all: &[Value], wanted: Rgb, count: usize) -> (Vec<Value>, bool) {
    let wanted = color::lab(wanted);
    let mut scored: Vec<(Option<f64>, f64, &Value)> = all
        .iter()
        .map(|art| {
            let palette: Vec<(Lab, f64)> = shared::list(&art["palette"])
                .iter()
                .filter_map(|entry| Some((color::lab(color::parse(entry[0].as_str()?)?), entry[1].as_f64()?)))
                .collect();
            let (fit, nearest) = color::score(wanted, &palette);
            (fit, nearest, art)
        })
        .filter(|(_, nearest, _)| nearest.is_finite())
        .collect();
    let real = scored.iter().any(|(fit, ..)| fit.is_some());
    scored.retain(|(fit, ..)| !real || fit.is_some());
    scored.sort_by(|a, b| {
        let first = a.0.unwrap_or(0.0).total_cmp(&b.0.unwrap_or(0.0));
        first.then(a.1.total_cmp(&b.1)).then_with(|| ui::text(a.2, "id").cmp(ui::text(b.2, "id")))
    });
    (scored.into_iter().take(count).map(|(.., art)| art.clone()).collect(), real)
}

async fn remember(ctx: &ExtensionContext, wanted: &str) {
    let wanted = wanted.to_owned();
    // A full disk must not stop the search itself.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        let mut recent = shared::list(&store["recent"]).to_vec();
        recent.retain(|known| *known != wanted.as_str());
        recent.insert(0, json!(wanted));
        recent.truncate(RECENT);
        store["recent"] = json!(recent);
        Ok(())
    })
    .await;
}

// ---------------------------------------------------------------- screens

/// The actions of an artwork, the preferred one first.
fn art_actions(view: &mut View, payload: &Value, art: &Value, open: bool) -> Vec<String> {
    let id = ui::text(art, "id");
    let mut found = vec![];
    if !open {
        found.push(("details", view.action("Show Details", "details", id)));
    }
    found.push(("copy", view.action("Copy Image", "copy-image", id)));
    if let Some(source) = art["source"].as_str() {
        found.push(("source", view.action("Open Source Page", "source", source)));
    }
    let wanted = ui::text(&payload["preferences"], "defaultAction");
    found.sort_by_key(|(name, _)| *name != wanted);
    let mut ids: Vec<String> = found.into_iter().map(|(_, id)| id).collect();
    ids.push(view.action("Download Image", "download", id));
    ids.push(view.action("Set as Wallpaper", "wallpaper", id));
    ids.push(view.action("Copy Image URL", "copy", ui::text(art, "image")));
    if let Some(source) = art["source"].as_str() {
        ids.push(view.action("Copy Source URL", "copy", source));
    }
    ids
}

fn swatch(view: &mut View, id: &str, color: &str, more: &[String]) -> Value {
    let mut ids = vec![view.action("Find Art with This Color", "color", color), view.action("Copy Color", "copy", color)];
    ids.extend_from_slice(more);
    let props = json!({"id": id, "title": color, "content": {"color": color}, "actionIds": ids});
    ui::node("Grid.Item", props, vec![])
}

/// Colours to start from, or a hint that the typed text is not a colour.
async fn start(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("start");
    let mut view = View::default();
    let query = ui::text(state, "query").trim().to_owned();
    let mut sections = vec![];
    if query.is_empty() {
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let recent: Vec<String> = shared::list(&saved["recent"]).iter().filter_map(|c| color::parse(c.as_str()?)).map(hex).collect();
        if !recent.is_empty() {
            let clear = [view.action("Clear Recent Colors", "clear", Value::Null)];
            let tiles = recent.iter().enumerate().map(|(i, c)| swatch(&mut view, &format!("recent-{i}"), c, &clear)).collect();
            sections.push(ui::node("Grid.Section", json!({"title": "Recent Colors"}), tiles));
        }
        let tiles = SUGGESTED.iter().enumerate().map(|(i, c)| swatch(&mut view, &format!("suggested-{i}"), c, &[])).collect();
        sections.push(ui::node("Grid.Section", json!({"title": "Suggested Colors"}), tiles));
    } else {
        let hint = "Type a color such as #B35A43, teal, rgb(179, 90, 67) or hsl(12, 45%, 48%).";
        sections.push(ui::empty("Grid.EmptyView", "That is not a color", hint, &[]));
    }
    let root = ui::node("Grid", grid_props(), sections);
    Ok(shared::finish(view, state, "Search Art by Color", root))
}

fn grid_props() -> Value {
    json!({
        "columns": 5,
        "searchBarPlaceholder": "Type a color: #B35A43, teal, rgb(...) or hsl(...)",
        "__hasServerSearch": true,
        "filtering": false,
    })
}

async fn results(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> CoreResult {
    state["screen"] = json!("results");
    let wanted = ui::text(state, "color").to_owned();
    let Some(parsed) = color::parse(&wanted) else { return start(ctx, state).await };
    let mut view = View::default();
    let back = view.callback("start", Value::Null);
    let rows = match catalog(ctx, payload, force).await {
        Err(reason) => vec![shared::nothing(&mut view, true, "Could not load the artworks", &reason, vec![])],
        Ok(all) => {
            let count = ui::text(&payload["preferences"], "resultCount").parse().ok().filter(|n| (1..=96).contains(n)).unwrap_or(48);
            let (found, real) = shared::blocking(move || Ok(search(shared::list(&all.data), parsed, count))).await?;
            let copy = view.action(&format!("Copy {wanted}"), "copy", wanted.as_str());
            let refresh = view.action("Refresh Catalog", "refresh", Value::Null);
            let tiles: Vec<Value> = found
                .iter()
                .map(|art| {
                    let mut ids = art_actions(&mut view, payload, art, false);
                    ids.extend([copy.clone(), refresh.clone()]);
                    let props = json!({
                        "id": art["id"], "title": art["title"], "subtitle": art["artist"], "content": art["image"], "actionIds": ids,
                    });
                    ui::node("Grid.Item", props, vec![])
                })
                .collect();
            state["found"] = json!(found);
            let title = match (real, &all.note) {
                (_, Some(note)) => note.clone(),
                (true, None) => format!("{} artworks with {wanted}", tiles.len()),
                (false, None) => format!("No close match for {wanted}. These come nearest"),
            };
            vec![ui::node("Grid.Section", json!({"title": title}), tiles)]
        }
    };
    let mut props = grid_props();
    props["backActionId"] = json!(back);
    Ok(shared::finish(view, state, &format!("Art with {wanted}"), ui::node("Grid", props, rows)))
}

async fn find(ctx: &ExtensionContext, payload: &Value, state: &mut Value, wanted: Rgb) -> CoreResult {
    state["color"] = json!(hex(wanted));
    results(ctx, payload, state, false).await
}

fn details(payload: &Value, state: &mut Value) -> CoreResult {
    state["screen"] = json!("details");
    let art = state["art"].clone();
    let random = state["random"] == true;
    let mut view = View::default();
    let mut ids = art_actions(&mut view, payload, &art, true);
    if random {
        ids.insert(0, view.action("Another Artwork", "random", Value::Null));
    }
    let palette: Vec<&str> = shared::list(&art["palette"]).iter().filter_map(|entry| entry[0].as_str()).collect();
    for color in &palette {
        ids.push(view.action(&format!("Find Art with {color}"), "color", *color));
    }
    if !palette.is_empty() {
        ids.push(view.action("Copy Palette", "copy", palette.join(", ")));
    }
    let title = ui::escape_markdown(ui::text(&art, "title"));
    let markdown = format!("# {title}\n\n![{title}]({})", ui::text(&art, "image"));
    let mut root = ui::node("Detail", json!({"markdown": markdown}), vec![]);
    if !random {
        ids.push(view.action("Back to Results", "back", Value::Null));
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    root["props"]["actionIds"] = json!(ids);
    let text = |key: &str| ui::text(&art, key).to_owned();
    let mut metadata = shared::labels(
        "Detail",
        &[("Artist", text("artist")), ("Date", text("date")), ("Museum", museum(ui::text(&art, "id")).into())],
    );
    if let (Some(rows), false) = (metadata["children"].as_array_mut(), palette.is_empty()) {
        let tags = palette.iter().map(|c| ui::node("Detail.Metadata.TagList.Item", json!({"text": c, "color": c}), vec![])).collect();
        rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "Palette"}), tags));
    }
    root["metadata"] = metadata;
    Ok(shared::finish(view, state, if random { "Random Artwork" } else { "Artwork" }, root))
}

async fn random(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> CoreResult {
    let mut all = match catalog(ctx, payload, force).await {
        Ok(all) => shared::list(&all.data).to_vec(),
        Err(reason) => {
            let mut view = View::default();
            let empty = shared::nothing(&mut view, false, "Could not load the artworks", &reason, vec![]);
            return Ok(shared::finish(view, state, "Random Artwork", ui::node("List", json!({}), vec![empty])));
        }
    };
    if all.is_empty() {
        return Err("The museum catalog is empty".into());
    }
    *state = json!({"random": true, "art": all.swap_remove(shared::random(all.len()))});
    details(payload, state)
}

// ---------------------------------------------------------------- picking a colour

/// The mean colour of a picture, mixed as light.
fn mean(png: &[u8]) -> Result<Rgb, String> {
    let picture = shared::decode(png)?.to_rgb8();
    let count = f64::from(picture.width()) * f64::from(picture.height());
    if count < 1.0 {
        return Err("The chosen area is empty".into());
    }
    let mut sum = [0f64; 3];
    for pixel in picture.pixels() {
        for (total, value) in sum.iter_mut().zip(pixel.0) {
            *total += f64::from(value).powf(2.2);
        }
    }
    Ok(sum.map(|total| (total / count).powf(1.0 / 2.2).round().clamp(0.0, 255.0) as u8))
}

/// The picture of a screen area that the user draws; `None` when they pressed Escape.
async fn area(ctx: &ExtensionContext) -> Result<Option<Vec<u8>>, String> {
    #[cfg(target_os = "macos")]
    {
        let folder = tempfile::tempdir_in(&ctx.paths.temp_dir).map_err(|_| "Could not create a temporary folder")?;
        let path = folder.path().join("area.png");
        let shot = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/sbin/screencapture"))
            .args(["-i", "-x", "-t", "png"])
            .arg(&path)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .status();
        tokio::time::timeout(std::time::Duration::from_secs(110), shot)
            .await
            .map_err(|_| "Choosing a screen area took too long")?
            .map_err(|_| "macOS could not capture the screen")?;
        // Escape leaves no file.
        if !path.exists() {
            return Ok(None);
        }
        shared::blocking(move || shared::read(&path)).await.map(Some)
    }
    #[cfg(not(target_os = "macos"))]
    {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use tezbar_extension_sdk::{CaptureReply, CaptureTarget};
        if !ctx.supports(sdk::CAPTURE_FEATURE) {
            return Err("This version of Tezbar cannot pick a screen area. Update Tezbar.".into());
        }
        match ctx.capture_screen(CaptureTarget::InteractiveRegion, 1024).await? {
            CaptureReply::Cancelled { .. } => Ok(None),
            CaptureReply::Captured { images } => {
                let image = images.first().ok_or("Tezbar returned no picture")?;
                STANDARD.decode(&image.data).map(Some).map_err(|_| "Tezbar returned a damaged picture".into())
            }
        }
    }
}

async fn pick(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let picked = match area(ctx).await {
        Ok(Some(png)) => shared::blocking(move || mean(&png)).await.map(Some),
        Ok(None) => Ok(None),
        Err(reason) => Err(reason),
    };
    let reason = match picked {
        Ok(Some(color)) => {
            remember(ctx, &hex(color)).await;
            return find(ctx, payload, state, color).await;
        }
        Ok(None) => "Drag over a small area of one color on the screen.".to_owned(),
        Err(reason) => reason,
    };
    state["screen"] = json!("pick");
    let mut view = View::default();
    let ids = [view.action("Pick Color", "pick", Value::Null), view.action("Enter Color Manually", "start", Value::Null)];
    let root = ui::node("Grid", grid_props(), vec![ui::empty("Grid.EmptyView", "No color picked", &reason, &ids)]);
    Ok(shared::finish(view, state, "Pick Color from Screen", root))
}

/// Opens the colour search with a colour from the selected text or the clipboard.
async fn from_clipboard(ctx: &ExtensionContext) -> CoreResult {
    let words = |reply: Value| reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned();
    // Having nothing selected is normal.
    let selected = ctx.host("host.selection.read", json!({})).await.map(words).unwrap_or_default();
    let color = match color::find(&selected) {
        Some(color) => color,
        None => {
            let copied = ctx.host("host.clipboard.read", json!({})).await.map(words)?;
            color::find(&copied).ok_or("There is no color in the selected text or on the clipboard. Copy one such as #B35A43.")?
        }
    };
    let request = json!({"commandName": "find-art-by-color", "launchContext": {"hex": hex(color)}});
    ctx.host("host.window.launchCommand", request).await?;
    Ok(sdk::unchanged())
}

// ---------------------------------------------------------------- actions

fn chosen(state: &Value, id: &Value) -> Option<Value> {
    let shown = Some(&state["art"]).filter(|art| art["id"] == *id);
    shown.or_else(|| shared::list(&state["found"]).iter().find(|art| art["id"] == *id)).cloned()
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let art = chosen(state, &data);
    if art.is_some() || verb == "source" {
        // Working with an artwork is a sign that its colour was worth keeping.
        if let Some(color) = state["color"].as_str() {
            remember(ctx, color).await;
        }
    }
    if verb == "source" {
        return ui::open_url(ctx, data.as_str().unwrap_or_default()).await;
    }
    if let Some(done) = shared::common(ctx, &verb, &data).await {
        return done;
    }
    match (verb.as_str(), art) {
        ("details", Some(art)) => {
            state["art"] = art;
            details(payload, state)
        }
        ("copy-image", Some(art)) => {
            let bytes = shared::picture(ui::text(&art, "image")).await?;
            Ok(ui::hud(shared::copy_picture(ctx, bytes).await?))
        }
        ("download", Some(art)) => {
            let bytes = shared::picture(ui::text(&art, "image")).await?;
            let path = shared::save_picture("", ui::text(&art, "title"), bytes).await?;
            Ok(ui::toast("Image saved", &path.to_string_lossy(), true))
        }
        ("wallpaper", Some(art)) => {
            let bytes = shared::picture(ui::text(&art, "image")).await?;
            let folder = ctx.paths.data_dir.join("artworks");
            let stem = shared::safe_stem(ui::text(&art, "id"));
            let path = shared::blocking(move || {
                let path = folder.join(format!("{stem}.{}", shared::sniff(&bytes).ok_or("That is not a picture")?));
                shared::write(&path, &bytes)?;
                Ok(path)
            })
            .await?;
            let pointer = ui::text(&payload["preferences"], "wallpaperScreen") == "current";
            shared::set_wallpaper(ctx, &path, pointer).await?;
            Ok(ui::toast("Wallpaper set", ui::text(&art, "title"), true))
        }
        ("color", _) => match data.as_str().and_then(color::parse) {
            Some(color) => {
                remember(ctx, &hex(color)).await;
                state["random"] = json!(false);
                find(ctx, payload, state, color).await
            }
            None => Err("That is not a color".into()),
        },
        ("random", _) => random(ctx, payload, state, false).await,
        ("pick", _) => pick(ctx, payload, state).await,
        ("clear", _) => {
            sdk::update_store(ctx, STORE, |store| {
                store["recent"] = json!([]);
                Ok(())
            })
            .await?;
            start(ctx, state).await
        }
        ("start", _) => {
            state["query"] = json!("");
            start(ctx, state).await
        }
        ("back", _) => results(ctx, payload, state, false).await,
        ("refresh", _) if state["color"].is_null() => random(ctx, payload, state, true).await,
        ("refresh", _) => results(ctx, payload, state, true).await,
        _ => redraw(ctx, payload, state).await,
    }
}

async fn redraw(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    match ui::text(state, "screen") {
        "details" => details(payload, state),
        "results" => results(ctx, payload, state, false).await,
        "start" => start(ctx, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("search-art-from-clipboard", "extension:run-command") => from_clipboard(ctx).await,
        ("pick-color-from-screen", "extension:run-command") => pick(ctx, payload, state).await,
        ("random-artwork", "extension:run-command") => random(ctx, payload, state, false).await,
        ("find-art-by-color", "extension:run-command") => {
            let given = [ui::text(&payload["launchContext"], "hex"), ui::text(&payload["argumentValues"], "color")];
            let given = given.into_iter().find(|text| !text.trim().is_empty()).unwrap_or_default();
            *state = json!({"query": ui::bounded(given, 200)});
            match color::parse(given) {
                Some(color) => {
                    remember(ctx, &hex(color)).await;
                    find(ctx, payload, state, color).await
                }
                None => start(ctx, state).await,
            }
        }
        (_, "extension:search-text-changed") if state["screen"] != "details" => {
            let query = ui::bounded(ui::text(payload, "searchText"), 200);
            if query.trim() == ui::text(state, "query").trim() {
                return Ok(sdk::unchanged());
            }
            state["query"] = json!(query);
            match color::parse(&query) {
                Some(color) => find(ctx, payload, state, color).await,
                None => start(ctx, state).await,
            }
        }
        (_, "extension:invoke-action") => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn art(id: &str, palette: Value) -> Value {
        artwork(&json!({"id": id, "title": "", "artist": null, "image": {"key": "a/b.webp"}, "palette": palette})).unwrap()
    }

    #[test]
    fn matching_artworks_come_first_and_the_nearest_replace_none() {
        let all = [
            art("met:2", json!([{"hex": "#2040C0", "share": 80}])),
            art("nga:1", json!([{"hex": "#C83232", "share": 60}, {"hex": "#000000", "share": 40}])),
            art("nga:0", json!([])),
        ];
        let (found, real) = search(&all, [200, 40, 40], 10);
        assert_eq!((found.len(), &found[0]["id"], real), (1, &json!("nga:1"), true));
        let (found, real) = search(&all, [250, 250, 20], 10);
        assert_eq!((found.len(), real), (2, false));
        assert_eq!(search(&[], [0, 0, 0], 5).0.len(), 0);
    }

    #[test]
    fn unusable_artworks_are_dropped() {
        for key in ["", "../x.webp", "a b", "https://x", "ж"] {
            assert!(artwork(&json!({"id": "met:1", "image": {"key": key}})).is_none(), "{key}");
        }
        let kept = art("met:1", json!([{"hex": "nope", "share": 1}, {"hex": "#fff", "share": 2.5}]));
        assert_eq!((&kept["title"], &kept["palette"]), (&json!("Untitled"), &json!([["#FFFFFF", 2.5]])));
        assert_eq!((museum("met:1"), museum("")), ("The Metropolitan Museum of Art", ""));
    }

    #[test]
    fn the_mean_colour_of_an_area() {
        let red = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(9, 4, image::Rgb([200, 40, 40])));
        assert_eq!(mean(&shared::png(&red).unwrap()).unwrap(), [200, 40, 40]);
        assert!(mean(b"nothing").is_err());
    }
}
