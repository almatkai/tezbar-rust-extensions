//! Series Rating Graphs: TV shows from an IMDb-style API and a table of episode ratings.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DEFAULT_API: &str = "https://api.tiffara.com";
const TOKEN_PAGE: &str = "https://www.themoviedb.org/settings/api";
const SEASONS_PER_TABLE: usize = 10;
const EPISODES_PER_TABLE: i64 = 60;
const MOST_EPISODE_PAGES: usize = 40;

/// The configured API without a slash at the end. Only this address may be plain HTTP.
fn api(payload: &Value) -> String {
    let set = shared::preference(payload, "apiBaseUrl");
    let set = set.trim_end_matches('/');
    if set.is_empty() { DEFAULT_API.into() } else { set.into() }
}

async fn load(url: &str, fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(url, fresh, async {
        let mut request = web::Request::get(url);
        request.allow_http = url.starts_with("http://");
        shared::open_access("The ratings service", request.send().await?)?.json()
    })
    .await
}

struct Show {
    id: String,
    title: String,
    original: String,
    years: String,
    rating: String,
    votes: String,
    poster: String,
}

fn years(data: &Value) -> String {
    let year = |key: &str| shared::int(&data[key]).map(|n| n.to_string());
    match (year("startYear"), year("endYear")) {
        (Some(from), Some(to)) if from == to => from,
        (Some(from), to) => format!("{from}–{}", to.unwrap_or_default()),
        _ => "Year unknown".into(),
    }
}

fn read(data: &Value) -> Option<Show> {
    let id = shared::id(&data["id"]);
    let title = [&data["primaryTitle"], &data["originalTitle"]].iter().map(|v| shared::show(v)).find(|t| !t.is_empty())?;
    let original = shared::show(&data["originalTitle"]);
    (id.starts_with("tt")).then(|| Show {
        id,
        original: if original == title { String::new() } else { original },
        title,
        years: years(data),
        rating: shared::num(&data["rating"]["aggregateRating"]).map(|n| format!("{n:.1}")).unwrap_or_default(),
        votes: shared::int(&data["rating"]["voteCount"]).map(shared::thousands).unwrap_or_default(),
        poster: shared::picture(&data["primaryImage"]["url"]),
    })
}

/// Actions for one show. The website from the settings comes first.
fn actions(view: &mut ui::View, id: &str, title: &str, poster: &str, preferred: &str) -> Vec<String> {
    let mut sites = [("seriesGraph", "Open SeriesGraph Page"), ("imdb", "Open IMDb Page"), ("tmdb", "Open TMDB Page")];
    if let Some(at) = sites.iter().position(|(site, _)| *site == preferred) {
        sites[..=at].rotate_right(1);
    }
    let mut out: Vec<String> = sites.iter().map(|(site, label)| view.action(label, "site", json!({"site": site, "id": id}))).collect();
    if !poster.is_empty() {
        let data = json!({"poster": poster, "title": title});
        out.push(view.action("Copy Poster", "copy-poster", data.clone()));
        out.push(view.action("Download Poster", "download-poster", data));
    }
    out
}

/// The layout in use: the last toggle, unless the setting was changed after it.
fn layout<'a>(saved: &'a Value, setting: &'a str) -> &'a str {
    let setting = if setting == "list" { "list" } else { "grid" };
    let toggled = ui::text(saved, "layout");
    if saved["layoutSetting"] == setting && !toggled.is_empty() { toggled } else { setting }
}

async fn search(ctx: &ExtensionContext, payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let saved = shared::choices(ctx).await;
    let setting = shared::preference(payload, "viewMode");
    let grid = layout(&saved, &setting) == "grid";
    if query.is_empty() {
        return Ok(shared::notice(state, ui::View::default(), "Search TV shows", "Type a title to see how its episodes are rated", &[], None));
    }
    let url = format!("{}/search/titles?query={}", api(payload), sdk::encode_component(&query));
    let data = match load(&url, fresh).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not search TV shows", &reason, "")),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let toggle = view.action(if grid { "Show as List" } else { "Show as Grid" }, "layout", if grid { "list" } else { "grid" });
    let shows = shared::list(&data["titles"]).iter().filter(|t| matches!(ui::text(t, "type"), "tvSeries" | "tvMiniSeries")).filter_map(read).take(100);
    let preferred = shared::preference(payload, "preferredWebsite");
    let mut rows = vec![];
    for show in shows {
        let mut ids = vec![view.action("Show Details", "push", json!({"id": show.id, "title": show.title, "poster": show.poster, "table": 0}))];
        ids.extend(actions(&mut view, &show.id, &show.title, &show.poster, &preferred));
        ids.push(toggle.clone());
        let star = if show.rating.is_empty() { String::new() } else { format!("★ {}", show.rating) };
        if grid {
            let subtitle = format!("{} {star}", show.years);
            rows.push(shared::tile(&show.id, &show.title, subtitle.trim(), &show.poster, "📺", &ids));
            continue;
        }
        let mut row = shared::row(&show.id, &show.title, "", &show.poster, &[star], &ids);
        let mut panel = ui::node("List.Item.Detail", json!({"markdown": shared::figure(&show.poster)}), vec![]);
        let rated = if show.rating.is_empty() { "Not rated".into() } else { format!("{} ({} votes)", show.rating, show.votes) };
        let facts = [("Title", show.title), ("Original title", show.original), ("Years", show.years), ("Rating", rated)];
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), shared::labels("List.Item.Detail", &facts));
        row["children"] = json!([panel]);
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No TV shows found", "Try another title", &[refresh], None));
    }
    let title = format!("Results for “{query}”");
    let root = if grid {
        let columns = shared::int(&saved["columns"]).unwrap_or(5).clamp(3, 8);
        let sizes = [("3", "Large"), ("5", "Medium"), ("8", "Small")];
        let menu = shared::menu(&mut view, "Size", &columns.to_string(), "columns", Value::Null, &sizes);
        let props = json!({"columns": columns, "aspectRatio": "2/3", "fit": "fill", "searchBarPlaceholder": "TV show", "searchBarAccessory": menu});
        ui::node("Grid", props, vec![ui::node("Grid.Section", json!({"title": title}), rows)])
    } else {
        ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "TV show"}), vec![ui::section(&title, rows)])
    };
    Ok(shared::finish(state, view, "Series Rating Graphs", root))
}

// ---- Episodes ----

/// Ratings by season and episode. An episode without a rating is `None`.
type Seasons = BTreeMap<i64, BTreeMap<i64, Option<f64>>>;

fn seasons(episodes: &[Value]) -> Seasons {
    let mut out = Seasons::new();
    for episode in episodes {
        let Some(season) = shared::int(&episode["season"]) else { continue };
        let season = out.entry(season).or_default();
        let next = season.keys().last().copied().unwrap_or(0).saturating_add(1);
        let number = shared::int(&episode["episodeNumber"]).unwrap_or(next);
        season.insert(number, shared::num(&episode["rating"]["aggregateRating"]));
    }
    out
}

fn mark(rating: f64) -> &'static str {
    match rating {
        9.0.. => "🔵",
        8.0.. => "🟢",
        7.0.. => "🟡",
        6.0.. => "🟠",
        5.0.. => "🔴",
        _ => "🟣",
    }
}

/// The table cut into parts that fit on a screen: up to ten seasons and sixty episodes each.
fn tables(all: &Seasons) -> Vec<String> {
    let numbers: Vec<i64> = all.keys().copied().collect();
    let parts = numbers.len().div_ceil(SEASONS_PER_TABLE).max(1);
    let size = numbers.len().div_ceil(parts).max(1);
    let mut out = vec![];
    for group in numbers.chunks(size) {
        let episodes = || group.iter().filter_map(|n| all.get(n)).flat_map(|season| season.keys().copied());
        let (Some(first), Some(last)) = (episodes().min(), episodes().max()) else { continue };
        let mut from = first;
        while from <= last {
            let to = last.min(from.saturating_add(EPISODES_PER_TABLE - 1));
            // A made-up episode number far from the others must not produce thousands of parts.
            let Some(start) = episodes().filter(|n| *n >= from).min() else { break };
            if start > to {
                from = start;
                continue;
            }
            let heads: Vec<String> = group.iter().map(|n| format!("S{n}")).collect();
            let mut text = format!("| Ep | {} |\n|{}\n", heads.join(" | "), " --- |".repeat(group.len() + 1));
            for episode in from..=to {
                let cells = group.iter().map(|season| match all.get(season).and_then(|s| s.get(&episode)) {
                    Some(Some(rating)) => format!("{} {rating:.1}", mark(*rating)),
                    Some(None) => "–".into(),
                    None => " ".into(),
                });
                text.push_str(&format!("| {episode} | {} |\n", cells.collect::<Vec<_>>().join(" | ")));
            }
            if to == last {
                let averages = group.iter().map(|season| {
                    let rated: Vec<f64> = all.get(season).into_iter().flat_map(|s| s.values().flatten().copied()).collect();
                    if rated.is_empty() { "–".into() } else { format!("**{:.1}**", rated.iter().sum::<f64>() / rated.len() as f64) }
                });
                text.push_str(&format!("| **Avg** | {} |\n", averages.collect::<Vec<_>>().join(" | ")));
            }
            out.push(text);
            if to == i64::MAX {
                break;
            }
            from = to + 1;
        }
    }
    out
}

/// All episodes, page by page. The flag says whether the end was reached.
async fn episodes(base: &str, id: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let first = format!("{base}/titles/{id}/episodes?pageSize=50");
    shared::cached(&format!("all {first}"), fresh, async {
        let (mut all, mut token) = (vec![], String::new());
        for page in 0..MOST_EPISODE_PAGES {
            let url = if page == 0 { first.clone() } else { format!("{first}&pageToken={}", sdk::encode_component(&token)) };
            let data = load(&url, fresh).await?;
            all.extend(shared::list(&data["episodes"]).to_vec());
            token = ui::text(&data, "nextPageToken").to_owned();
            if token.is_empty() {
                break;
            }
        }
        Ok(json!({"episodes": all, "complete": token.is_empty()}))
    })
    .await
}

async fn details(payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (id, base) = (shared::id(&screen["id"]), api(payload));
    let page = format!("https://www.imdb.com/title/{id}/");
    let url = format!("{base}/titles/{id}");
    let (data, ratings) = tokio::join!(load(&url, fresh), episodes(&base, &id, fresh));
    let data = match data {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not load the show", &reason, &page)),
    };
    let known = shared::show(&screen["title"]);
    let show = read(&data);
    let title = show.as_ref().map_or(known, |show| show.title.clone());
    let poster = show.as_ref().map_or(shared::picture(&screen["poster"]), |show| show.poster.clone());
    let mut text = format!("# {}\n\n{}", ui::escape_markdown(&title), shared::figure(&poster));
    text.push_str(&format!("{}\n\n", ui::escape_markdown(&shared::prose(&data["plot"], 1500))));
    let mut view = ui::View::default();
    let (mut ids, mut count, mut total) = (vec![], String::new(), String::new());
    match ratings {
        Ok(ratings) => {
            let all = seasons(shared::list(&ratings["episodes"]));
            let parts = tables(&all);
            count = all.len().to_string();
            total = all.values().map(BTreeMap::len).sum::<usize>().to_string();
            let at = shared::int(&screen["table"]).and_then(|n| usize::try_from(n).ok()).unwrap_or(0).min(parts.len().saturating_sub(1));
            text.push_str("## Episode Ratings\n\n");
            match parts.get(at) {
                Some(table) => {
                    text.push_str("🔵 9+ · 🟢 8+ · 🟡 7+ · 🟠 6+ · 🔴 5+ · 🟣 below 5\n\n");
                    if parts.len() > 1 {
                        text.push_str(&format!("Part {} of {}\n\n", at + 1, parts.len()));
                    }
                    text.push_str(table);
                }
                None => text.push_str("There are no episode ratings for this show yet.\n"),
            }
            if ratings["complete"] == false {
                text.push_str("\nThis show has more episodes than can be loaded here.\n");
            }
            if at + 1 < parts.len() {
                ids.push(view.action("Next Part", "set", json!({"table": at + 1})));
            }
            if at > 0 {
                ids.push(view.action("Previous Part", "set", json!({"table": at - 1})));
            }
        }
        Err(reason) => text.push_str(&format!("## Episode Ratings\n\nCould not load the ratings: {}. Press Refresh to try again.\n", reason.trim_end_matches('.'))),
    }
    let preferred = shared::preference(payload, "preferredWebsite");
    let mut all_ids = actions(&mut view, &id, &title, &poster, &preferred);
    let first = all_ids.remove(0);
    all_ids.splice(0..0, std::iter::once(first).chain(ids));
    all_ids.push(view.action("Refresh", "refresh", Value::Null));
    let facts = show.map(|show| {
        let rated = if show.rating.is_empty() { String::new() } else { format!("★ {} ({} votes)", show.rating, show.votes) };
        [("Original title", show.original), ("Years", show.years), ("Rating", rated), ("Seasons", count), ("Episodes", total)]
    });
    let mut metadata = facts.map(|facts| shared::labels("Detail", &facts)).unwrap_or_default();
    metadata.extend(shared::tags("Genres", &shared::names(&data["genres"])));
    Ok(shared::finish(state, view, &title, shared::detail(&text, metadata, &all_ids)))
}

// ---- Actions ----

/// The show's number at TMDB, which SeriesGraph uses as well.
async fn tmdb_id(token: &str, id: &str) -> Result<i64, String> {
    let url = format!("https://api.themoviedb.org/3/find/{id}?external_source=imdb_id");
    let data = shared::cached(&url, false, async {
        let reply = web::Request::get(&url).bearer(token).header("Accept", "application/json").send().await?;
        if reply.status == 401 {
            return Err("TMDB rejected the access token. Check it in the extension settings.".into());
        }
        reply.success()?.json()
    })
    .await?;
    shared::int(&data["tv_results"][0]["id"]).ok_or_else(|| "TMDB does not know this show".into())
}

async fn poster(url: &str) -> Result<(Vec<u8>, &'static str), String> {
    let link = shared::picture(&json!(url));
    let body = web::Request::get(link).limit(20 * 1024 * 1024).timeout(30).send().await?.success()?.body;
    let kind = match body.as_slice() {
        [0xFF, 0xD8, 0xFF, ..] => "jpg",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => return Err("The service did not return an image".into()),
    };
    Ok((body, kind))
}

async fn copy_poster(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    let (bytes, kind) = poster(ui::text(data, "poster")).await?;
    let (folder, stem) = (ctx.paths.data_dir.join("posters"), shared::file_stem(ui::text(data, "title")));
    let path = shared::blocking(move || {
        // The clipboard only refers to the file, so it has to stay. The one before can go.
        let _ = std::fs::remove_dir_all(&folder);
        shared::save_new(&folder, &stem, kind, &bytes)
    })
    .await?;
    let reply = ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?;
    ui::checked(reply, "Tezbar could not write to the clipboard")?;
    Ok(ui::hud("Poster copied"))
}

async fn download_poster(ctx: &ExtensionContext, payload: &Value, data: &Value) -> CoreResult {
    let set = shared::preference(payload, "downloadPath");
    let folder = shared::expand_home(if set.is_empty() { "~/Downloads" } else { &set });
    if !folder.is_absolute() {
        return Err("Set a full folder path as the download path in the extension settings".into());
    }
    let (bytes, kind) = poster(ui::text(data, "poster")).await?;
    let stem = shared::file_stem(ui::text(data, "title"));
    let path = shared::blocking(move || shared::save_new(&folder, &stem, kind, &bytes)).await?;
    if payload["preferences"]["showInFinderAfterDownload"] != false {
        // The file is saved, so a file manager that does not open is no failure.
        let _ = ctx.host("host.shell.reveal", json!({"path": path})).await;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(ui::toast("Poster saved", &name, true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "copy-poster" => return copy_poster(ctx, &data).await,
                "download-poster" => return download_poster(ctx, payload, &data).await,
                "columns" => {
                    let columns = shared::chosen(payload).and_then(|text| text.parse::<i64>().ok()).unwrap_or(5);
                    shared::choose(ctx, "columns", json!(columns)).await?;
                }
                "layout" => {
                    let setting = if shared::preference(payload, "viewMode") == "list" { "list" } else { "grid" };
                    shared::choose(ctx, "layoutSetting", json!(setting)).await?;
                    shared::choose(ctx, "layout", data).await?;
                }
                _ => {
                    let (site, id) = (ui::text(&data, "site"), ui::text(&data, "id"));
                    if site == "imdb" {
                        return ui::open_url(ctx, &format!("https://www.imdb.com/title/{id}/")).await;
                    }
                    let token = shared::preference(payload, "tmdbAccessToken");
                    if !token.is_empty() {
                        let number = tmdb_id(&token, id).await?;
                        let page = if site == "tmdb" { "https://www.themoviedb.org/tv/" } else { "https://seriesgraph.com/show/" };
                        return ui::open_url(ctx, &format!("{page}{number}")).await;
                    }
                    shared::push(state, json!({"needsToken": true}));
                }
            }
            false
        }
    };
    let screen = shared::top(state);
    if screen["needsToken"] == true {
        let text = "SeriesGraph and TMDB pages are found with a free TMDB read access token. Enter it in the extension settings. IMDb pages open without it.";
        Ok(shared::needs_key(state, "Add a TMDB access token", text, TOKEN_PAGE))
    } else if screen["id"].is_string() {
        details(payload, state, fresh).await
    } else {
        search(ctx, payload, state, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(season: &str, number: i64, rating: f64) -> Value {
        json!({"season": season, "episodeNumber": number, "rating": {"aggregateRating": rating}})
    }

    #[test]
    fn a_table_has_a_column_per_season_and_averages() {
        let all = seasons(&[episode("1", 1, 9.0), episode("1", 2, 8.0), episode("2", 1, 4.94), json!({"season": "2"}), json!({"season": "?"}), json!(null)]);
        let parts = tables(&all);
        assert_eq!(parts.len(), 1);
        assert_eq!(
            parts[0],
            "| Ep | S1 | S2 |\n| --- | --- | --- |\n| 1 | 🔵 9.0 | 🟣 4.9 |\n| 2 | 🟢 8.0 | – |\n| **Avg** | **8.5** | **4.9** |\n"
        );
    }

    #[test]
    fn long_shows_are_cut_into_parts() {
        let many: Vec<Value> = (1..=21).map(|n| episode(&n.to_string(), 1, 7.0)).collect();
        assert_eq!(tables(&seasons(&many)).len(), 3);
        let daily: Vec<Value> = (1..=130).map(|n| episode("1", n, 7.0)).collect();
        assert_eq!(tables(&seasons(&daily)).len(), 3);
        assert!(tables(&seasons(&[])).is_empty());
        let odd = [episode("1", 1, 7.0), episode("1", i64::MAX, 7.0), episode("1", i64::MIN, 7.0)];
        assert_eq!(tables(&seasons(&odd)).len(), 3);
    }

    #[test]
    fn years_layout_and_address() {
        assert_eq!(years(&json!({"startYear": 2022})), "2022–");
        assert_eq!(years(&json!({"startYear": 2019, "endYear": 2019})), "2019");
        let saved = json!({"layout": "list", "layoutSetting": "grid"});
        assert_eq!((layout(&saved, "grid"), layout(&saved, "list"), layout(&json!({}), "")), ("list", "list", "grid"));
        assert_eq!(layout(&json!({"layout": "grid", "layoutSetting": "grid"}), "list"), "list");
        assert_eq!(api(&json!({"preferences": {"apiBaseUrl": " http://nas:8080/ "}})), "http://nas:8080");
        assert_eq!(api(&json!({})), DEFAULT_API);
    }

    #[test]
    fn the_preferred_website_comes_first() {
        for (preferred, first) in [("imdb", "Open IMDb Page"), ("tmdb", "Open TMDB Page"), ("seriesGraph", "Open SeriesGraph Page"), ("", "Open SeriesGraph Page")] {
            let mut view = ui::View::default();
            assert_eq!(actions(&mut view, "tt1", "", "", preferred).len(), 3);
            assert_eq!(view.actions[0]["title"], first);
        }
    }
}
