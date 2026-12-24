//! Genius: finds songs by title or by remembered words, and shows a song's details. The lyrics
//! themselves are only on the song's Genius page, which the main action opens.
use crate::shared::{self, Step};
use chrono::{Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const API: &str = "https://genius.com/api";
const HISTORY: &str = "history";
const KEPT: usize = 100;

struct Song {
    id: String,
    title: String,
    art: String,
    url: String,
    /// A few of the words that matched, so that the right song can be recognised.
    matched: String,
}

fn song(hit: &Value) -> Option<Song> {
    let result = &hit["result"];
    let song = Song {
        id: shared::id(&result["id"]),
        title: shared::show(&result["full_title"]),
        art: ["song_art_image_thumbnail_url", "header_image_thumbnail_url"]
            .iter()
            .map(|key| shared::picture(&result[*key]))
            .find(|link| !link.is_empty())
            .unwrap_or_default(),
        url: shared::show(&result["url"]),
        matched: shared::clip(&shared::show(&hit["highlights"][0]["value"]), 60),
    };
    (!song.id.is_empty() && !song.title.is_empty()).then_some(song)
}

fn songs(data: &Value, by_words: bool) -> Vec<Song> {
    let response = &data["response"];
    let hits = if by_words { &response["sections"][0]["hits"] } else { &response["hits"] };
    let mut out: Vec<Song> = vec![];
    for found in shared::list(hits).iter().filter_map(song) {
        if out.iter().all(|known| known.id != found.id) {
            out.push(found);
        }
    }
    out
}

async fn remember(ctx: &ExtensionContext, song: Value) {
    // Losing a history entry must not stop the song from opening.
    let _ = sdk::update_store(ctx, HISTORY, move |store| {
        let mut items = shared::list(&store["items"]).to_vec();
        items.retain(|item| item["songId"] != song["songId"]);
        items.insert(0, song);
        items.truncate(KEPT);
        store["items"] = json!(items);
        Ok(())
    })
    .await;
}

async fn history(ctx: &ExtensionContext, state: &mut Value, by_words: bool) -> CoreResult {
    let store = sdk::read_store(ctx, HISTORY).await?;
    let mut view = ui::View::default();
    let clear = view.action("Clear All History", "clear", Value::Null);
    let rows: Vec<Value> = shared::list(&store["items"])
        .iter()
        .take(KEPT)
        .map(|item| {
            let (id, title, url) = (shared::id(&item["songId"]), shared::show(&item["title"]), shared::show(&item["url"]));
            let viewed = Utc.timestamp_millis_opt(shared::int(&item["viewedAt"]).unwrap_or_default()).single();
            let viewed = viewed.map(|t| t.with_timezone(&Local).format("%-d %b %Y, %H:%M").to_string()).unwrap_or_default();
            let actions = [
                view.action("Show Song Details", "song", item.clone()),
                view.action("Open Lyrics on Genius", "open", url),
                view.action("Remove from History", "remove", json!({"id": id, "title": title})),
                clear.clone(),
            ];
            shared::row(&id, &title, "", &shared::picture(&item["thumbnail"]), &[viewed], &actions)
        })
        .collect();
    if rows.is_empty() {
        let text = if by_words { "Type some words from the song" } else { "Type a song title or an artist" };
        return Ok(shared::notice(state, ui::View::default(), "Search Genius", text, &[], None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": placeholder(by_words)}), vec![ui::section("Recently Viewed", rows)]);
    Ok(shared::finish(state, view, "Genius", root))
}

fn placeholder(by_words: bool) -> &'static str {
    if by_words { "Words from the song" } else { "Song title or artist" }
}

async fn search(state: &mut Value, by_words: bool, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let path = if by_words { "search/lyrics" } else { "search" };
    let url = format!("{API}/{path}?q={}", sdk::encode_component(&query));
    let data = match shared::get("Genius", &url, fresh).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not search Genius", &reason, "https://genius.com")),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = songs(&data, by_words)
        .iter()
        .map(|song| {
            let kept = json!({"songId": song.id, "title": song.title, "thumbnail": song.art, "url": song.url});
            let actions = [
                view.action("Show Song Details", "song", kept),
                view.action("Open Lyrics on Genius", "open", song.url.as_str()),
                view.action("Copy Link", "copy", song.url.as_str()),
            ];
            let matched = if by_words { song.matched.as_str() } else { "" };
            shared::row(&song.id, &song.title, matched, &song.art, &[], &actions)
        })
        .collect();
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No songs found", "Try other words", &[refresh], None));
    }
    let title = format!("Results for “{query}”");
    let root = ui::node("List", json!({"searchBarPlaceholder": placeholder(by_words)}), vec![ui::section(&title, rows)]);
    Ok(shared::finish(state, view, "Genius", root))
}

fn page(song: &Value, known: &Value) -> (String, Vec<Value>) {
    let title = shared::show(&song["title"]);
    let title = if title.is_empty() { shared::show(&known["title"]) } else { title };
    let artist = shared::show(&song["primary_artist"]["name"]);
    let mut text = format!("# {}\n\n", ui::escape_markdown(&title));
    if !artist.is_empty() {
        text.push_str(&format!("by **{}**\n\n", ui::escape_markdown(&artist)));
    }
    text.push_str(&shared::figure(&shared::picture(&song["song_art_image_thumbnail_url"])));
    let about = shared::prose(&song["description_preview"], 350);
    if about.chars().any(char::is_alphanumeric) {
        text.push_str(&format!("## About\n\n{}\n\n", ui::escape_markdown(&about)));
    }
    text.push_str("The lyrics are on the song's Genius page.\n");
    let released = [&song["release_date_for_display"], &song["release_date"]].iter().map(|v| shared::show(v)).find(|t| !t.is_empty());
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Artist", artist),
            ("Featuring", shared::joined(&song["featured_artists"])),
            ("Album", shared::show(&song["album"]["name"])),
            ("Released", released.unwrap_or_default()),
            ("Recorded at", shared::show(&song["recording_location"])),
        ],
    );
    rows.extend(shared::tags("Producers", &shared::names(&song["producer_artists"])));
    rows.extend(shared::tags("Writers", &shared::names(&song["writer_artists"])));
    for media in shared::list(&song["media"]).iter().take(6) {
        let name = match ui::text(media, "provider") {
            "spotify" => "Spotify",
            "youtube" => "YouTube",
            "soundcloud" => "SoundCloud",
            "apple_music" => "Apple Music",
            _ => continue,
        };
        rows.extend(shared::link_row("Listen", name, ui::text(media, "url")));
    }
    (text, rows)
}

async fn details(state: &mut Value, fresh: bool) -> CoreResult {
    let known = shared::top(state)["song"].clone();
    let url = shared::show(&known["url"]);
    let api = format!("{API}/songs/{}", shared::id(&known["songId"]));
    let data = match shared::get("Genius", &api, fresh).await {
        Ok(data) if data["response"]["song"].is_object() => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "Genius sent no details for this song".into());
            return Ok(shared::failed(state, "Could not load the song", &reason, &url));
        }
    };
    let (markdown, metadata) = page(&data["response"]["song"], &known);
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Lyrics on Genius", "open", url.as_str()),
        view.action("Copy Link", "copy", url.as_str()),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let title = shared::show(&known["title"]);
    Ok(shared::finish(state, view, &title, shared::detail(&markdown, metadata, &actions)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let by_words = command == "lyric-search";
    let root = json!({"q": ui::bounded(ui::text(&payload["argumentValues"], "query").trim(), 200)});
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "song" => {
                    let mut entry = data.clone();
                    entry["viewedAt"] = json!(Utc::now().timestamp_millis());
                    remember(ctx, entry).await;
                    shared::push(state, json!({"song": data}));
                }
                "remove" => {
                    let title = shared::show(&data["title"]);
                    if !shared::confirm(ctx, "Remove from history?", &title, "Remove").await? {
                        return Ok(sdk::unchanged());
                    }
                    sdk::update_store(ctx, HISTORY, move |store| {
                        if let Some(items) = store["items"].as_array_mut() {
                            items.retain(|item| item["songId"] != data["id"]);
                        }
                        Ok(())
                    })
                    .await?;
                }
                _ => {
                    if !shared::confirm(ctx, "Clear the whole history?", "This cannot be undone.", "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    sdk::update_store(ctx, HISTORY, |store| {
                        store["items"] = json!([]);
                        Ok(())
                    })
                    .await?;
                }
            }
            false
        }
    };
    if shared::top(state)["song"].is_object() {
        details(state, fresh).await
    } else if shared::query(state).is_empty() {
        history(ctx, state, by_words).await
    } else {
        search(state, by_words, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: i64) -> Value {
        json!({"result": {"id": id, "full_title": "Тест by\u{a0}Группа", "url": "https://genius.com/x"},
               "highlights": [{"value": "слово ".repeat(200)}]})
    }

    #[test]
    fn matched_words_stay_short() {
        let data = json!({"response": {"sections": [{"hits": [hit(1), hit(1), {"result": {}}, hit(2)]}]}});
        let found = songs(&data, true);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "Тест by Группа");
        assert!(found.iter().all(|song| song.matched.chars().count() <= 61));
        assert!(songs(&data, false).is_empty());
    }

    #[test]
    fn a_page_needs_no_fields_and_escapes_them() {
        page(&json!({}), &json!({}));
        let (text, _) = page(&json!({"title": "[x](y)", "description_preview": "?"}), &json!({}));
        assert!(text.contains("\\[x\\]") && !text.contains("About"), "{text}");
    }
}
