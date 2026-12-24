//! Anilist Airing Schedule: anime that is airing or announced, and where to stream it.
use crate::shared::{self, Step};
use chrono::DateTime;
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://graphql.anilist.co";
const SITE: &str = "https://anilist.co";
const PAGE: i64 = 50;

const AIRING: &str = "query($size:Int){Page(page:1,perPage:$size){media(type:ANIME,status:RELEASING,sort:POPULARITY_DESC){\
    id status(version:2) title{english romaji} coverImage{large extraLarge}}}}";
const SEARCH: &str = "query($size:Int,$search:String){Page(page:1,perPage:$size){\
    media(type:ANIME,search:$search,status_in:[RELEASING,NOT_YET_RELEASED]){\
    id status(version:2) title{english romaji} coverImage{large extraLarge}}}}";
const ONE: &str = "query($id:Int){Media(id:$id,type:ANIME){id status(version:2) title{english romaji} description siteUrl \
    coverImage{large} nextAiringEpisode{episode airingAt} externalLinks{url site type language}}}";

async fn api(query: &str, variables: Value, fresh: bool) -> Result<Arc<Value>, String> {
    let body = json!({"query": query, "variables": variables});
    let load = async {
        let reply = shared::send("AniList", web::Request::post(API, body.clone())).await?;
        let mut data = reply.json()?;
        match data["data"].take() {
            Value::Object(data) => Ok(Value::Object(data)),
            _ => {
                let reason = shared::show(&data["errors"][0]["message"]);
                Err(if reason.is_empty() { "AniList sent an answer this extension does not understand".into() } else { format!("AniList: {reason}") })
            }
        }
    };
    shared::cached(&format!("anilist {body}"), shared::age(fresh), load).await
}

fn name(anime: &Value) -> String {
    shared::first(&[shared::show(&anime["title"]["english"]), shared::show(&anime["title"]["romaji"]), "Untitled".into()])
}

fn status(anime: &Value) -> (&'static str, &'static str) {
    match ui::text(anime, "status") {
        "RELEASING" => ("Currently airing", "green"),
        "NOT_YET_RELEASED" => ("Not yet airing", "yellow"),
        "FINISHED" => ("Finished", "secondaryText"),
        "HIATUS" => ("On a break", "orange"),
        "CANCELLED" => ("Cancelled", "red"),
        _ => ("Status unknown", "secondaryText"),
    }
}

async fn grid(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let data = if query.is_empty() {
        api(AIRING, json!({"size": PAGE}), fresh).await?
    } else {
        shared::settle_typing().await;
        api(SEARCH, json!({"size": PAGE, "search": query}), fresh).await?
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let cells: Vec<Value> = shared::list(&data["Page"]["media"])
        .iter()
        .take(PAGE as usize)
        .filter_map(|anime| {
            let (id, title) = (shared::int(&anime["id"])?, name(anime));
            let cover = &anime["coverImage"];
            let picture = shared::first(&[shared::picture(&cover["large"]), shared::picture(&cover["extraLarge"])]);
            let actions = [
                view.action("More Info", "push", json!({"v": "anime", "id": id, "name": title})),
                view.action("Open on AniList", "open", format!("{SITE}/anime/{id}")),
                refresh.clone(),
            ];
            let props = json!({"id": id.to_string(), "title": title, "subtitle": status(anime).0, "content": picture, "actionIds": actions});
            Some(ui::node("Grid.Item", props, vec![]))
        })
        .collect();
    if cells.is_empty() {
        let text = format!("Nothing airing or announced matches “{}”.", ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "No anime found", &text, &[refresh], None));
    }
    let root = ui::node("Grid", json!({"columns": 5, "fit": "fill", "searchBarPlaceholder": "Search anime", "actionIds": [refresh]}), cells);
    Ok(shared::finish(state, view, "Airing Schedule", root))
}

/// The streaming sites, each address once. A site can appear per language.
fn streams(anime: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![];
    for link in shared::list(&anime["externalLinks"]).iter().filter(|link| link["type"] == "STREAMING") {
        let (site, language) = (shared::show(&link["site"]), shared::show(&link["language"]));
        let Some(url) = web::safe_link(ui::text(link, "url")).filter(|url| !found.iter().any(|(_, known)| known == url)) else { continue };
        let label = if language.is_empty() { site } else { format!("{site} ({language})") };
        if !label.is_empty() && found.len() < 30 {
            found.push((label, url));
        }
    }
    found
}

async fn anime(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let data = api(ONE, json!({"id": screen["id"]}), fresh).await?;
    let anime = &data["Media"];
    if anime.is_null() {
        return Err("AniList no longer lists this anime".into());
    }
    let title = name(anime);
    let mut view = ui::View::default();
    let mut actions: Vec<String> =
        streams(anime).into_iter().map(|(site, url)| view.action(&format!("Watch on {site}"), "open", url)).collect();
    let page = shared::first(&[ui::text(anime, "siteUrl").to_owned(), format!("{SITE}/anime/{}", screen["id"])]);
    actions.push(view.action("Open on AniList", "open", page));
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let text = shared::html_text(&ui::bounded(ui::text(anime, "description"), 8000));
    let text = if text.is_empty() { "No description.".into() } else { text };
    let cover = shared::picture(&anime["coverImage"]["large"]);
    let cover = if cover.is_empty() || cover.contains(['(', ')']) { String::new() } else { format!("![]({cover})\n\n") };

    let mut rows = shared::labels("Detail", &[("Title", title.clone()), ("Original Title", shared::show(&anime["title"]["romaji"]))]);
    let (label, color) = status(anime);
    rows.extend(shared::tags("Detail", "Status", &[(label.into(), color)]));
    let next = &anime["nextAiringEpisode"];
    if let Some(time) = next["airingAt"].as_i64().and_then(|seconds| DateTime::from_timestamp(seconds, 0)) {
        let episode = shared::int(&next["episode"]).map(|n| format!("Episode {n}, ")).unwrap_or_default();
        rows.extend(shared::labels("Detail", &[("Next Episode", format!("{episode}{}", shared::local_moment(time)))]));
    }
    let root = shared::detail(&format!("{cover}## Description\n\n{text}"), &actions, rows);
    Ok(shared::finish(state, view, &title, root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "grid", "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "anime" => anime(state, &screen, fresh).await,
        _ => grid(state, &screen, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load AniList", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_streaming_links_that_can_be_opened_are_offered() {
        let link = |kind: &str, site: &str, url: &str| json!({"type": kind, "site": site, "url": url});
        let mut german = link("STREAMING", "Netflix", "https://n.example/de");
        german["language"] = json!("German");
        let anime = json!({"externalLinks": [
            link("STREAMING", "Hulu", "http://h.example/1"), link("STREAMING", "Hulu", "http://h.example/1"),
            link("SOCIAL", "X", "https://x.example/"), link("STREAMING", "Bad", "javascript:1"), german,
        ]});
        let sites: Vec<String> = streams(&anime).into_iter().map(|(site, _)| site).collect();
        assert_eq!(sites, ["Hulu", "Netflix (German)"]);
    }

    #[test]
    fn a_missing_english_title_falls_back() {
        assert_eq!(name(&json!({"title": {"english": null, "romaji": "Аниме"}})), "Аниме");
        assert_eq!(name(&json!({})), "Untitled");
    }
}
