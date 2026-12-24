//! Metacritic: films, games and TV shows with their critic scores.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://www.metacritic.com";
const API: &str = "https://backend.metacritic.com/finder/metacritic/search";
const PAGE: i64 = 32;

fn picture(item: &Value) -> String {
    let image = &item["images"][0];
    let direct = shared::picture(&image["imageUrl"]);
    let path = ui::text(image, "bucketPath").trim_start_matches('/');
    if !direct.is_empty() || path.is_empty() {
        return direct;
    }
    let bucket = Some(ui::text(image, "bucketType").trim_matches('/')).filter(|b| !b.is_empty()).unwrap_or("catalog");
    shared::picture(&json!(format!("{SITE}/a/img/{bucket}/{path}")))
}

/// What it is, and the part of the address for that kind.
fn kind(item: &Value) -> (String, &'static str) {
    match ui::text(item, "type") {
        "game-title" => ("Game".into(), "game"),
        "show" => ("TV show".into(), "tv"),
        "movie" => ("Movie".into(), "movie"),
        _ => (shared::show(&item["type"]), ""),
    }
}

fn link(item: &Value) -> String {
    let reviews = ui::text(&item["criticScoreSummary"], "url");
    if reviews.starts_with('/') && !reviews.starts_with("//") {
        return format!("{SITE}{reviews}");
    }
    let (slug, (_, path)) = (shared::id(&item["slug"]), kind(item));
    if slug.is_empty() || path.is_empty() { String::new() } else { format!("{SITE}/{path}/{slug}/") }
}

fn score(item: &Value) -> Option<i64> {
    shared::int(&item["criticScoreSummary"]["score"]).filter(|n| (0..=100).contains(n))
}

fn colour(score: i64) -> (&'static str, &'static str) {
    match score {
        75.. => ("🟢", "green"),
        50.. => ("🟡", "yellow"),
        _ => ("🔴", "red"),
    }
}

fn released(item: &Value) -> String {
    let date = shared::show(&item["releaseDate"]);
    if date.is_empty() { shared::int(&item["premiereYear"]).filter(|y| *y > 0).map(|y| y.to_string()).unwrap_or_default() } else { date }
}

/// Actions for a title besides the first one.
fn actions(view: &mut ui::View, item: &Value) -> Vec<String> {
    let mut out = vec![];
    let link = link(item);
    if !link.is_empty() {
        out.push(view.action("Open on Metacritic", "open", link));
    }
    let score = score(item).map_or("no score".into(), |n| n.to_string());
    out.push(view.action("Copy Title and Score", "copy", format!("{} ({score})", shared::show(&item["title"]))));
    out
}

const SIZES: [(&str, &str); 3] = [("4", "Large"), ("5", "Medium"), ("6", "Small")];

async fn search(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    if query.is_empty() {
        return Ok(shared::notice(state, ui::View::default(), "Search Metacritic", "Type the title of a movie, a game or a TV show", &[], None));
    }
    let base = format!("{API}/{}/web?limit={PAGE}", sdk::encode_component(&query));
    let load = |page: i64, _| {
        let url = format!("{base}&offset={}", (page - 1) * PAGE);
        async move { shared::get("Metacritic", &url, fresh).await }
    };
    let more = |data: &Value, page: i64| shared::int(&data["data"]["totalResults"]).unwrap_or(0) > page * PAGE;
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search Metacritic", &reason, SITE)),
    };
    let columns = shared::int(&shared::choices(ctx).await["columns"]).unwrap_or(4).clamp(4, 6);
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut tiles = vec![];
    let items = found.pages.iter().flat_map(|page| shared::list(&page["data"]["items"]));
    for (index, item) in items.filter(|item| item["type"] != "person").enumerate() {
        let title = shared::show(&item["title"]);
        if title.is_empty() {
            continue;
        }
        let mut ids = vec![view.action("Show Details", "push", json!({"item": item}))];
        ids.extend(actions(&mut view, item));
        let rated = score(item).map_or("No score".into(), |n| format!("{} {n}", colour(n).0));
        let year = released(item).chars().take(4).collect::<String>();
        let subtitle = [rated, kind(item).0, year].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        tiles.push(shared::tile(&format!("title-{index}"), &title, &subtitle, &picture(item), "🎬", &ids));
    }
    let mut reply = if tiles.is_empty() {
        shared::notice(state, view, "Nothing found", "Try another title", &[refresh], None)
    } else {
        let menu = shared::menu(&mut view, "Size", &columns.to_string(), "columns", Value::Null, &SIZES);
        let props = json!({"columns": columns, "searchBarPlaceholder": "Movie, game or TV show", "searchBarAccessory": menu});
        let section = ui::node("Grid.Section", json!({"title": format!("Results for “{query}”")}), tiles);
        shared::finish(state, view, "Metacritic", ui::node("Grid", props, vec![section]))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

fn duration(value: &Value) -> String {
    let text = shared::show(value);
    if value.is_number() { format!("{text} min") } else { text }
}

fn page(item: &Value) -> (String, Vec<Value>) {
    let title = shared::show(&item["title"]);
    let mut text = format!("# {}\n\n{}", ui::escape_markdown(&title), shared::figure(&picture(item)));
    let (kind, path) = kind(item);
    // The service sets all three for a game, although only one of them makes sense.
    let badges: &[_] = if path == "game" { &[("mustPlay", "Must-play")] } else { &[("mustSee", "Must-see"), ("mustWatch", "Must-watch")] };
    if let Some((_, badge)) = badges.iter().find(|(key, _)| item[*key] == true) {
        text.push_str(&format!("**{badge}**\n\n"));
    }
    text.push_str(&ui::escape_markdown(&shared::prose(&item["description"], 3000)));
    let mut rows = shared::labels("Detail", &[("Type", kind)]);
    if let Some(score) = score(item) {
        let tag = ui::node("Detail.Metadata.TagList.Item", json!({"text": format!("{} {score}", colour(score).0), "color": colour(score).1}), vec![]);
        rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "Critic score"}), vec![tag]));
    }
    rows.extend(shared::labels(
        "Detail",
        &[
            ("Released", released(item)),
            ("Genres", shared::joined(&item["genres"])),
            ("Platforms", shared::joined(&item["platforms"])),
            ("Age rating", shared::show(&item["rating"])),
            ("Seasons", shared::int(&item["seasonCount"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()),
            ("Duration", duration(&item["duration"])),
        ],
    ));
    (text, rows)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(..) => {
            let columns = shared::chosen(payload).and_then(|text| text.parse::<i64>().ok()).unwrap_or(4);
            shared::choose(ctx, "columns", json!(columns)).await?;
            false
        }
    };
    let item = shared::top(state)["item"].clone();
    if !item.is_object() {
        return search(ctx, state, fresh).await;
    }
    let mut view = ui::View::default();
    let ids = actions(&mut view, &item);
    let (text, metadata) = page(&item);
    Ok(shared::finish(state, view, &shared::show(&item["title"]), shared::detail(&text, metadata, &ids)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_pictures_and_links() {
        let game = json!({"type": "game-title", "slug": "zelda", "criticScoreSummary": {"score": "96", "url": "/game/zelda/critic-reviews/"},
            "images": [{"bucketType": "catalog", "bucketPath": "/provider/6/3/x.jpg", "imageUrl": null}]});
        assert_eq!(score(&game), Some(96));
        assert_eq!(picture(&game), "https://www.metacritic.com/a/img/catalog/provider/6/3/x.jpg");
        assert_eq!(link(&game), "https://www.metacritic.com/game/zelda/critic-reviews/");
        assert_eq!(link(&json!({"type": "show", "slug": "lost"})), "https://www.metacritic.com/tv/lost/");
        assert_eq!(link(&json!({"type": "show", "slug": "../x", "criticScoreSummary": {"url": "//evil.example"}})), "");
        assert_eq!((score(&json!({})), picture(&json!({})).as_str()), (None, ""));
        assert_eq!((colour(75).1, colour(74).1, colour(49).1), ("green", "yellow", "red"));
    }

    #[test]
    fn a_page_shows_one_fitting_badge() {
        let (text, _) = page(&json!({"title": "*Z*", "type": "game-title", "mustSee": true, "mustWatch": true, "mustPlay": true}));
        assert!(text.contains("Must-play") && !text.contains("Must-see") && text.contains("\\*Z\\*"), "{text}");
        let (text, _) = page(&json!({"type": "movie", "mustSee": true, "mustWatch": false, "mustPlay": true}));
        assert!(text.contains("Must-see") && !text.contains("Must-play"), "{text}");
        assert_eq!((duration(&json!(120)), duration(&json!("2 h")), duration(&json!(null))), ("120 min".into(), "2 h".into(), "".into()));
    }
}
