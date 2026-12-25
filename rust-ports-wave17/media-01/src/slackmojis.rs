//! Slackmojis: the emoji directory of slackmojis.com.
use crate::shared::{self, cached, pages, query, wanted, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const TITLE: &str = "Slackmojis";
/// The directory sends 500 emojis at once, which are shown in portions.
const PORTION: i64 = 100;
const SERVED: i64 = 500;
const FOUND: usize = 24;

async fn fetch(query: &str, page: i64, fresh: bool) -> Result<Vec<Value>, String> {
    let path = if query.is_empty() { "emojis.json" } else { "emojis/search.json" };
    let mut url = Url::parse("https://slackmojis.com/").and_then(|url| url.join(path)).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("page", &page.to_string());
    if !query.is_empty() {
        url.query_pairs_mut().append_pair("query", query);
    }
    let data = cached(url.as_str(), fresh, async {
        let data = web::Request::get(url.clone()).timeout(15).json().await?;
        if data.is_array() { Ok(data) } else { Err("Slackmojis sent an answer Tezbar could not read".into()) }
    })
    .await?;
    Ok(shared::list(&data).to_vec())
}

/// One portion of the directory, or one page of a search.
async fn load(query: &str, page: i64, fresh: bool) -> Result<Value, String> {
    if !query.is_empty() {
        let rows = fetch(query, page - 1, fresh).await?;
        return Ok(json!({"more": rows.len() >= FOUND, "rows": rows}));
    }
    let start = (page - 1) * PORTION;
    // Only the first portion of what is sent at once loads it again.
    let rows = fetch("", start / SERVED, fresh && start % SERVED == 0).await?;
    let skip = usize::try_from(start % SERVED).unwrap_or_default();
    let take = usize::try_from(PORTION).unwrap_or_default();
    let more = rows.len() > skip + take || rows.len() as i64 >= SERVED;
    Ok(json!({"rows": rows.into_iter().skip(skip).take(take).collect::<Vec<_>>(), "more": more}))
}

async fn draw(state: &mut Value, fresh: bool) -> CoreResult {
    let query = query(state);
    let result = match pages(wanted(state), |page| load(&query, page, fresh)).await {
        Ok(result) => result,
        Err(reason) => return Ok(shared::failed(state, "The emojis could not be loaded", &reason)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut tiles = vec![];
    for (index, emoji) in result.rows.iter().enumerate() {
        let (name, image) = (shared::show(&emoji["name"]), shared::picture(&emoji["image_url"]));
        if name.is_empty() || image.is_empty() {
            continue;
        }
        let data = json!({"name": name, "url": image});
        let actions = [
            view.action("Copy Emoji", "file", data.clone()),
            view.action("Download Emoji", "download", data),
            view.action("Copy Image URL", "copy", image.as_str()),
            refresh.clone(),
        ];
        tiles.push(shared::tile(&format!("e{index}"), &name, &shared::show(&emoji["category"]["name"]), &image, "🙂", &actions));
    }
    if tiles.is_empty() {
        let text = if query.is_empty() { "The directory is empty at the moment." } else { "Try another word." };
        return Ok(shared::notice(state, view, "No emojis found", text, &[refresh], None));
    }
    let root = ui::node("Grid", json!({"columns": 8, "searchBarPlaceholder": "Search emojis"}), tiles);
    let mut reply = shared::finish(state, view, TITLE, root);
    result.attach(state, &mut reply);
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            let (name, bytes) = (ui::text(&data, "name"), shared::fetch_picture(ui::text(&data, "url")).await?);
            if verb == "file" {
                // As a file, so that animated emojis stay animated.
                shared::copy_picture(ctx, name, bytes, true).await?;
                return Ok(ui::hud("Emoji copied"));
            }
            let format = shared::sniff(&bytes).unwrap_or("png");
            let path = shared::save("", name, format, bytes).await?;
            shared::reveal(ctx, &path).await?;
            return Ok(ui::toast("Emoji saved", &path.to_string_lossy(), true));
        }
    };
    draw(state, fresh).await
}
