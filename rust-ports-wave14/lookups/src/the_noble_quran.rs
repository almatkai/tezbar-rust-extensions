//! The Noble Quran: surahs and ayahs from the Al Quran Cloud service, and saved ayahs.
use crate::shared::{self, list, ACT, MORE, PAGE, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "https://api.alquran.cloud/v1";
const SITE: &str = "https://quran.com";
const FAVORITES: &str = "favorites";
const NO_EDITION: &str = "Choose an edition in the extension settings";
const WRONG_EDITION: &str =
    "The service does not have the chosen edition. Choose another one in the extension settings.";

/// The text never changes, so an answer is kept for good.
async fn cached(ctx: &ExtensionContext, name: &str, path: &str, edition: Option<&str>) -> Result<Value, String> {
    let known = sdk::read_store(ctx, name).await.unwrap_or_default();
    if !list(&known["rows"]).is_empty() {
        return Ok(known["rows"].clone());
    }
    let reply = web::Request::get(format!("{SERVICE}/{path}")).json().await?;
    let data = &reply["data"];
    let rows = match edition {
        // For an unknown edition the service sends another one instead of an error.
        Some(edition) if data["edition"]["identifier"].as_str().is_some_and(|id| id != edition) => {
            return Err(WRONG_EDITION.into());
        }
        Some(_) => data["ayahs"].clone(),
        None => data.clone(),
    };
    if list(&rows).is_empty() {
        return Err("The service sent no text".into());
    }
    let saved = rows.clone();
    let _ = sdk::update_store(ctx, name, move |store| {
        store["rows"] = saved;
        Ok(())
    })
    .await;
    Ok(rows)
}

fn settle(state: &mut Value, key: &str, result: Result<Value, String>) {
    (state[key], state["error"]) = match result {
        Ok(rows) => (rows, Value::Null),
        Err(error) => (Value::Null, json!(error)),
    };
}

async fn load_surahs(ctx: &ExtensionContext, state: &mut Value) {
    let result = cached(ctx, "surahs", "surah", None).await;
    settle(state, "surahs", result);
}

async fn load_ayahs(ctx: &ExtensionContext, state: &mut Value, preferences: &Value) {
    let edition = ui::text(preferences, "edition");
    let number = state["surah"]["number"].as_u64().unwrap_or(0);
    let result = if edition.is_empty() {
        Err(NO_EDITION.into())
    } else {
        let safe = |c: char| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' };
        let file = format!("surah-{number}-{}", edition.chars().map(safe).take(80).collect::<String>());
        let path = format!("surah/{number}/{}", sdk::encode_component(edition));
        cached(ctx, &file, &path, Some(edition)).await
    };
    settle(state, "ayahs", result);
}

/// A surah matches by its name or number.
fn surah_matches(surah: &Value, query: &str) -> bool {
    let query = query.to_lowercase();
    ui::text(surah, "englishName").to_lowercase().contains(&query)
        || surah["number"].as_u64().is_some_and(|n| n.to_string().contains(&query))
}

/// An ayah matches by its number or a part of its text.
fn ayah_matches(ayah: &Value, query: &str) -> bool {
    match query.parse::<u64>() {
        Ok(_) => ayah["numberInSurah"].as_u64().is_some_and(|n| n.to_string().starts_with(query)),
        Err(_) => ui::text(ayah, "text").to_lowercase().contains(&query.to_lowercase()),
    }
}

fn place(surah: &Value, ayah: &Value) -> (u64, u64) {
    (surah.as_u64().unwrap_or(0), ayah.as_u64().unwrap_or(0))
}

fn citation(text: &str, name: &str, (surah, ayah): (u64, u64)) -> String {
    format!("{}\n\n{name} {surah}:{ayah}", text.trim())
}

fn heading(text: &str) -> String {
    format!("### {}", ui::escape_markdown(&ui::clean_line(text, 12_000)))
}

fn surahs(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let mut rows: Vec<Value> = vec![];
    if let Some(error) = state["error"].as_str() {
        rows.push(shared::failure(&mut view, "Could not load the surahs", error, "", false));
    } else {
        for surah in list(&state["surahs"]).iter().filter(|s| surah_matches(s, &query)).take(200) {
            let number = surah["number"].as_u64().unwrap_or(0);
            let link = format!("{SITE}/{number}");
            let actions = vec![
                view.action("Read", "read", surah.clone()),
                view.action("Read in Browser", "open", link.as_str()),
                view.action("Copy Link", "copy", link.as_str()),
            ];
            let title = format!("{number}. {}", ui::text(surah, "englishName"));
            let meaning = ui::text(surah, "englishNameTranslation");
            let mut row = ui::list_item(&number.to_string(), &title, meaning, None, actions);
            let ayahs = format!("{} ayahs", shared::count(&surah["numberOfAyahs"]));
            row["props"]["accessories"] = json!([{"text": ayahs}, {"text": ui::text(surah, "revelationType")}]);
            rows.push(row);
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No surah found", "Search by name or number.", &[]));
        }
    }
    let root = shared::search_list(&query, "Search by name or number", rows);
    shared::finish(view, state, "Quran", root)
}

fn ayahs(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let surah = state["surah"].clone();
    let name = ui::text(&surah, "englishName");
    let limit = state["limit"].as_u64().map_or(PAGE, |n| n as usize);
    let mut more = false;
    let mut rows = vec![];
    if let Some(error) = state["error"].as_str() {
        let settings = error == NO_EDITION || error == WRONG_EDITION;
        rows.push(shared::failure(&mut view, "Could not load the surah", error, "", settings));
    } else {
        let found: Vec<&Value> = list(&state["ayahs"]).iter().filter(|a| ayah_matches(a, &query)).collect();
        more = found.len() > limit;
        let mut lines = vec![];
        for ayah in found.into_iter().take(limit) {
            let at = place(&surah["number"], &ayah["numberInSurah"]);
            let text = ui::text(ayah, "text");
            let favorite = json!({"text": text, "surah": name, "surahNumber": at.0, "ayahNumber": at.1});
            let actions = vec![
                view.action("Read in Browser", "open", format!("{SITE}/{}/{}", at.0, at.1)),
                view.action("Copy Ayah", "copy", citation(text, name, at)),
                view.action("Add to Favorites", "add", favorite),
            ];
            let number = at.1.to_string();
            let mut row = ui::list_item(&number, &number, &ui::clean_line(text, 120), None, actions);
            row["children"] = json!([shared::side_panel(&heading(text), &[])]);
            lines.push(row);
        }
        if lines.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No ayah found", "Search by number or by a word of the text.", &[]));
        } else {
            let count = shared::count(&surah["numberOfAyahs"]);
            let title = format!("{name}: {}, {count} ayahs", ui::text(&surah, "englishNameTranslation"));
            rows.push(ui::section(&title, lines));
        }
    }
    let mut root = shared::search_list(&query, "Search by number or word", rows);
    root["props"]["isShowingDetail"] = json!(state["error"].is_null());
    root["props"]["pagination"] = json!({"hasMore": more});
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    shared::finish(view, state, "Ayahs", root)
}

fn show(state: &mut Value) -> Value {
    match state["surah"].is_object() {
        true => ayahs(state),
        false => surahs(state),
    }
}

async fn favorites(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = match sdk::read_store(ctx, FAVORITES).await {
        Err(_) => {
            let reason = "The file with your favorites is damaged.";
            vec![shared::failure(&mut view, "Could not read your favorites", reason, "", false)]
        }
        Ok(store) if list(&store["items"]).is_empty() => {
            let hint = "Open the Quran command, read a surah and add an ayah to your favorites.";
            vec![ui::empty("List.EmptyView", "No favorite ayahs yet", hint, &[])]
        }
        Ok(store) => {
            let rows = list(&store["items"]).iter().take(500).map(|item| {
                let at = place(&item["surahNumber"], &item["ayahNumber"]);
                let (text, name) = (ui::text(item, "text"), ui::text(item, "surah"));
                let actions = vec![
                    view.action("Copy Ayah", "copy", citation(text, name, at)),
                    view.action("Read in Browser", "open", format!("{SITE}/{}/{}", at.0, at.1)),
                    view.action("Remove from Favorites", "remove", json!([at.0, at.1])),
                ];
                let key = format!("{}:{}", at.0, at.1);
                let mut row = ui::list_item(&key, name, &key, None, actions);
                row["children"] = json!([shared::side_panel(&heading(&ui::bounded(text, 3000)), &[])]);
                row
            });
            rows.collect()
        }
    };
    let filled = rows.iter().any(|row| row["type"] == "List.Item");
    let props = json!({"searchBarPlaceholder": "Search favorites", "isShowingDetail": filled});
    shared::finish(view, state, "Favorite Ayahs", ui::node("List", props, rows))
}

fn same(item: &Value, at: (u64, u64)) -> bool {
    place(&item["surahNumber"], &item["ayahNumber"]) == at
}

async fn add(ctx: &ExtensionContext, ayah: Value) -> CoreResult {
    let at = place(&ayah["surahNumber"], &ayah["ayahNumber"]);
    let failed = |_| "Your favorites could not be saved".to_owned();
    let known = sdk::read_store(ctx, FAVORITES).await.map_err(failed)?;
    if list(&known["items"]).iter().any(|item| same(item, at)) {
        return Ok(ui::toast("This ayah is already in your favorites", "", true));
    }
    let saved = sdk::update_store(ctx, FAVORITES, move |store| {
        let mut items = list(&store["items"]).to_vec();
        items.push(ayah);
        store["items"] = json!(items);
        Ok(())
    });
    saved.await.map_err(failed)?;
    Ok(ui::toast("Added to your favorites", "", true))
}

async fn remove(ctx: &ExtensionContext, at: (u64, u64)) -> CoreResult {
    let saved = sdk::update_store(ctx, FAVORITES, move |store| {
        let kept: Vec<Value> = list(&store["items"]).iter().filter(|item| !same(item, at)).cloned().collect();
        store["items"] = json!(kept);
        Ok(())
    });
    saved.await.map_err(|_| "Your favorites could not be saved".into())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let saved = command == "favorite";
    match op {
        RUN if saved => return Ok(favorites(ctx, state).await),
        RUN => {
            *state = json!({"query": ""});
            load_surahs(ctx, state).await;
        }
        SEARCH if !saved => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            state["limit"] = json!(PAGE);
        }
        MORE if !saved => state["limit"] = json!(state["limit"].as_u64().unwrap_or(0) + PAGE as u64),
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "add" => return add(ctx, data).await,
                "remove" => {
                    let at = place(&data[0], &data[1]);
                    let question = format!("Remove ayah {}:{} from your favorites?", at.0, at.1);
                    if !shared::confirm(ctx, &question, "Remove").await? {
                        return Ok(sdk::unchanged());
                    }
                    remove(ctx, at).await?;
                    return Ok(favorites(ctx, state).await);
                }
                _ if saved => return Ok(favorites(ctx, state).await),
                "read" => {
                    state["before"] = state["query"].take();
                    state["query"] = json!("");
                    state["surah"] = data;
                    state["limit"] = json!(PAGE);
                    load_ayahs(ctx, state, &payload["preferences"]).await;
                }
                "back" => {
                    state["query"] = state["before"].take();
                    for key in ["surah", "ayahs", "error"] {
                        state[key] = Value::Null;
                    }
                }
                "refresh" if state["surah"].is_object() => load_ayahs(ctx, state, &payload["preferences"]).await,
                "refresh" => load_surahs(ctx, state).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surahs_match_by_name_or_number() {
        let surah = json!({"number": 112, "englishName": "Al-Ikhlaas", "englishNameTranslation": "Sincerity"});
        for (query, expected) in [("", true), ("ikh", true), ("11", true), ("12", true), ("sinc", false), ("ж", false)] {
            assert_eq!(surah_matches(&surah, query), expected, "{query}");
        }
        assert!(!surah_matches(&json!({}), "1"));
    }

    #[test]
    fn ayahs_match_by_number_or_text() {
        let ayah = json!({"numberInSurah": 12, "text": "Во имя Аллаха, 7"});
        for (query, expected) in
            [("", true), ("1", true), ("12", true), ("2", false), ("7", false), ("ИМЯ", true), ("😀", false)]
        {
            assert_eq!(ayah_matches(&ayah, query), expected, "{query}");
        }
    }

    #[test]
    fn a_citation_names_its_place() {
        assert_eq!(citation("Text\n", "Al-Faatiha", (1, 3)), "Text\n\nAl-Faatiha 1:3");
    }
}
