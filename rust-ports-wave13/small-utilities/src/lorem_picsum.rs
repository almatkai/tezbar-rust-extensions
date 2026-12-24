//! Lorem Picsum: a link to a random photo of a given size, and a browser for the photo list.
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://picsum.photos";
/// The service answers "Invalid size" above this.
const LARGEST: u32 = 5000;
const THUMBNAIL: u64 = 200;
const PAGE: usize = 100;
const MOST_PHOTOS: usize = 2000;

fn side(name: &str, text: &str) -> Result<u32, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|size| (1..=LARGEST).contains(size))
        .ok_or_else(|| format!("{name} must be a whole number from 1 to {LARGEST}"))
}

fn random_link(arguments: &Value) -> Result<String, String> {
    let mut link = format!("{SITE}/{}", side("Width", ui::text(arguments, "width"))?);
    let height = ui::text(arguments, "height");
    if !height.trim().is_empty() {
        link.push_str(&format!("/{}", side("Height", height)?));
    }
    if ui::text(arguments, "grayscale") == "true" {
        link.push_str("?grayscale");
    }
    Ok(link)
}

async fn random_photo(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let link = random_link(&payload["argumentValues"])?;
    if ui::text(&payload["preferences"], "action") == "paste" {
        let reply = ctx.host("host.clipboard.pasteText", json!({"text": link})).await?;
        ui::checked(reply, "Tezbar could not paste into the active app")?;
        // A notice would bring the launcher back in front of that app.
        return Ok(sdk::unchanged());
    }
    ui::checked(sdk::copy(ctx, &link).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view("Image link copied"))
}

/// The fields the grid needs, or nothing when the entry is unusable.
fn photo(raw: &Value) -> Option<Value> {
    let id = ui::text(raw, "id");
    let (width, height) = (raw["width"].as_u64()?, raw["height"].as_u64()?);
    let plain = !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    if !plain || width == 0 || height == 0 {
        return None;
    }
    Some(json!({
        "id": id,
        "author": ui::clean_line(ui::text(raw, "author"), 200),
        "width": width,
        "height": height,
        "page": web::safe_link(ui::text(raw, "url")),
        "image": web::safe_link(ui::text(raw, "download_url"))?,
    }))
}

/// A link to the photo scaled down to fit a square, never enlarged.
fn thumbnail(id: &str, width: u64, height: u64) -> String {
    let longest = u128::from(width.max(height).max(THUMBNAIL));
    let fit = |side: u64| (u128::from(side) * u128::from(THUMBNAIL) / longest).max(1);
    format!("{SITE}/id/{id}/{}/{}", fit(width), fit(height))
}

async fn fetch(page: u64) -> Result<(Vec<Value>, bool), String> {
    let link = format!("{SITE}/v2/list?page={page}&limit={PAGE}");
    let reply = web::Request::get(link).send().await?.success()?;
    let more = reply.header("link").is_some_and(|links| links.contains("rel=\"next\""));
    let data = reply.json()?;
    let entries = data.as_array().ok_or("The photo list has changed its format")?;
    Ok((entries.iter().filter_map(photo).collect(), more))
}

/// Fetches the page after the last one and adds it. Changes nothing when that fails.
async fn load(state: &mut Value) -> Result<(), String> {
    let page = state["page"].as_u64().unwrap_or(0) + 1;
    let (found, more) = fetch(page).await?;
    let mut photos = state["photos"].as_array().cloned().unwrap_or_default();
    // The list can shift between two requests and repeat an entry.
    let known: HashSet<String> = photos.iter().map(|p| ui::text(p, "id").to_owned()).collect();
    photos.extend(found.into_iter().filter(|p| !known.contains(ui::text(p, "id"))));
    photos.truncate(MOST_PHOTOS);
    state["more"] = json!(more && photos.len() < MOST_PHOTOS);
    state["photos"] = json!(photos);
    state["page"] = json!(page);
    Ok(())
}

fn tile(view: &mut ui::View, photo: &Value, refresh: &str) -> Value {
    let (id, image) = (ui::text(photo, "id"), ui::text(photo, "image"));
    let (width, height) = (photo["width"].as_u64().unwrap_or(1), photo["height"].as_u64().unwrap_or(1));
    let mut ids = vec![];
    if let Some(page) = photo["page"].as_str() {
        ids.push(view.action("Open Original Page", "open", page));
    }
    ids.push(view.action("Open Image in Browser", "open", image));
    ids.push(view.action("Copy Image URL", "copy", image));
    ids.push(refresh.to_owned());
    ui::node(
        "Grid.Item",
        json!({
            "id": format!("photo-{id}"),
            "title": ui::text(photo, "author"),
            "subtitle": format!("{width} x {height}"),
            "content": thumbnail(id, width, height),
            "actionIds": ids,
        }),
        vec![],
    )
}

fn render(state: &mut Value, problem: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let photos = state["photos"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut rows: Vec<Value> = photos.iter().map(|photo| tile(&mut view, photo, &refresh)).collect();
    if rows.is_empty() {
        let (title, text) = match problem {
            Some(reason) => ("Could not load the photos", reason),
            None => ("No photos", "The photo list is empty right now."),
        };
        let text = format!("{}. Choose Refresh to try again.", text.trim_end_matches('.'));
        rows.push(ui::empty("Grid.EmptyView", title, &text, &[refresh]));
    }
    let root = ui::node(
        "Grid",
        json!({
            "searchBarPlaceholder": "Filter loaded photos by author",
            "pagination": {"pageSize": PAGE, "hasMore": state["more"] == true},
        }),
        rows,
    );
    let mut reply = view.finish(state, "Lorem Picsum Images", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn first_page(state: &mut Value) -> Value {
    *state = json!({});
    let problem = load(state).await.err();
    render(state, problem.as_deref())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (command, op) {
        ("index", "extension:run-command") => random_photo(ctx, payload).await,
        ("list", "extension:run-command") => Ok(first_page(state).await),
        ("list", "extension:load-more") if state["more"] == true => match load(state).await {
            Ok(()) => Ok(render(state, None)),
            // Keep what is on screen; moving to the end again retries.
            Err(reason) => Ok(ui::toast("Could not load more photos", &reason, false)),
        },
        ("list", "extension:invoke-action") => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let link = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => ui::open_url(ctx, link).await,
                "copy" => ui::copy_text(ctx, link, "Image link copied").await,
                "refresh" => Ok(first_page(state).await),
                _ => Ok(render(state, None)),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_follow_the_arguments() {
        let link = |w: &str, h: &str, g: &str| random_link(&json!({"width": w, "height": h, "grayscale": g}));
        assert_eq!(link("300", "", "").unwrap(), "https://picsum.photos/300");
        assert_eq!(link(" 300 ", "200", "true").unwrap(), "https://picsum.photos/300/200?grayscale");
        assert_eq!(random_link(&json!({"width": "5000"})).unwrap(), "https://picsum.photos/5000");
        for bad in ["", "0", "-3", "5001", "12.5", "300abc", "300/../x", "сто", "🖼"] {
            assert!(link(bad, "", "").unwrap_err().starts_with("Width"), "{bad}");
        }
        assert!(link(&"9".repeat(10_000), "", "").is_err());
        assert!(link("300", "tall", "").unwrap_err().starts_with("Height"));
        assert!(random_link(&Value::Null).is_err());
    }

    #[test]
    fn thumbnails_keep_the_shape_and_are_not_enlarged() {
        assert_eq!(thumbnail("7", 5000, 3333), "https://picsum.photos/id/7/200/133");
        assert_eq!(thumbnail("7", 1000, 4000), "https://picsum.photos/id/7/50/200");
        assert_eq!(thumbnail("7", 120, 80), "https://picsum.photos/id/7/120/80");
        assert_eq!(thumbnail("7", u64::MAX, 1), "https://picsum.photos/id/7/200/1");
    }

    #[test]
    fn unusable_entries_are_dropped() {
        let good = json!({"id": "1", "author": "Ада 🌄\n", "width": 4, "height": 3,
            "url": "javascript:alert(1)", "download_url": "https://picsum.photos/id/1/4/3"});
        let kept = photo(&good).unwrap();
        assert_eq!((ui::text(&kept, "author"), &kept["page"]), ("Ада 🌄", &Value::Null));
        for (field, value) in [
            ("id", json!("../x")),
            ("id", json!("")),
            ("width", json!(0)),
            ("height", json!("3")),
            ("download_url", json!("file:///c:/x")),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            assert!(photo(&bad).is_none(), "{field}");
        }
        assert!(photo(&json!([])).is_none());
    }
}
