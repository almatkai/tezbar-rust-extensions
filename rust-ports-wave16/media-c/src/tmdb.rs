//! The Movie Database: search, charts, and TV shows down to a single episode.
use crate::shared::{self, Step, ASIDE};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://www.themoviedb.org";
const RECENT: &str = "recent-shows";
const RECENT_KEPT: usize = 10;
const IMAGES: usize = 60;

// ---- The service ----

/// Loads one page of the API. The long "read access token" of an account works as well as its
/// short key, and it only travels in a header.
async fn ask(key: &str, path: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let load = async {
        let url = format!("https://api.themoviedb.org/3/{path}");
        if key.starts_with("eyJ") {
            return web::Request::get(url).bearer(key).json().await;
        }
        let mark = if path.contains('?') { '&' } else { '?' };
        web::Request::get(format!("{url}{mark}api_key={}", sdk::encode_component(key))).json().await
    };
    shared::cached(&shared::account_key(key, path), fresh, load).await
}

/// The address of a picture in one of the sizes that the service offers.
fn image(path: &Value, size: &str) -> String {
    let path = path.as_str().unwrap_or_default();
    let safe = path.starts_with('/') && path.len() < 200 && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b));
    if safe { format!("https://image.tmdb.org/t/p/{size}{path}") } else { String::new() }
}

/// "movie" or "tv", for an address.
fn kind_of(value: &Value) -> Option<&'static str> {
    match value.as_str()? {
        "movie" => Some("movie"),
        "tv" => Some("tv"),
        _ => None,
    }
}

fn name_of(entry: &Value) -> String {
    let names = ["title", "name", "original_title", "original_name"];
    names.iter().map(|key| shared::show(&entry[*key])).find(|name| !name.is_empty()).unwrap_or_else(|| "Untitled".into())
}

fn date_of(entry: &Value) -> String {
    ["release_date", "first_air_date", "air_date"].iter().map(|key| shared::show(&entry[*key])).find(|date| !date.is_empty()).unwrap_or_default()
}

fn rating(entry: &Value) -> String {
    shared::num(&entry["vote_average"]).filter(|n| *n > 0.0).map(|n| format!("★ {n:.1}")).unwrap_or_default()
}

fn rating_with_votes(entry: &Value) -> String {
    let votes = shared::int(&entry["vote_count"]).filter(|n| *n > 0).map(|n| format!(" ({})", shared::count(n, "vote"))).unwrap_or_default();
    match rating(entry) {
        rating if rating.is_empty() => "Not rated".into(),
        rating => format!("{rating}{votes}"),
    }
}

fn number(value: &Value) -> i64 {
    shared::int(value).filter(|n| *n >= 0).unwrap_or(0)
}

// ---- Rows that several screens share ----

/// The actions of a film or a show, in the order that fits the command.
fn title_actions(view: &mut ui::View, entry: &Value, kind: &str, seasons_first: bool) -> Vec<String> {
    let (id, name) = (number(&entry["id"]), name_of(entry));
    let page = format!("{SITE}/{kind}/{id}");
    let mut out = vec![view.action("Show Details", "push", json!({"screen": "title", "kind": kind, "id": id}))];
    if kind == "tv" {
        let seasons = view.action("Show Seasons", "seasons", json!({"id": id, "name": name}));
        out.insert(if seasons_first { 0 } else { 1 }, seasons);
    }
    for (label, what) in [("Show Posters", "posters"), ("Show Backdrops", "backdrops")] {
        out.push(view.action(label, "push", json!({"screen": "images", "kind": kind, "id": id, "what": what, "language": "all"})));
    }
    out.push(view.action("Open in TMDB", "open", page.as_str()));
    out.push(view.action("Copy Title", "copy", name));
    out.push(view.action("Copy TMDB ID", "copy", id.to_string()));
    out.push(view.action("Copy Link", "copy", page));
    out
}

/// A list row with a panel that says what the short entry already knows.
fn entry_row(key: &str, entry: &Value, kind: &str, actions: &[String]) -> Value {
    let date = date_of(entry);
    let mut row = shared::row(key, &name_of(entry), &shared::year(&date), &image(&entry["poster_path"], "w200"), &[rating(entry)], actions);
    let text = format!("{}{}", shared::figure(&image(&entry["backdrop_path"], "w500")), ui::escape_markdown(&shared::prose(&entry["overview"], 3000)));
    let facts = [
        ("Kind", if kind == "tv" { "TV show".to_owned() } else { "Movie".to_owned() }),
        (if kind == "tv" { "First Aired" } else { "Released" }, shared::day(&date)),
        ("Last Aired", shared::day(&shared::show(&entry["last_air_date"]))),
        ("Rating", rating_with_votes(entry)),
        ("TMDB ID", number(&entry["id"]).to_string()),
    ];
    shared::aside(&mut row, &text, shared::labels(ASIDE, &facts));
    row
}

fn entries(view: &mut ui::View, all: &[Value], fixed: Option<&'static str>, seasons_first: bool, extra: &[String]) -> Vec<Value> {
    let mut rows = vec![];
    for (index, entry) in all.iter().enumerate() {
        let Some(kind) = fixed.or_else(|| kind_of(&entry["media_type"])).filter(|_| number(&entry["id"]) > 0) else { continue };
        let mut actions = title_actions(view, entry, kind, seasons_first);
        actions.extend(extra.iter().cloned());
        rows.push(entry_row(&format!("{kind}-{index}"), entry, kind, &actions));
    }
    rows
}

/// Pages of a list. The service allows at most 500.
async fn paged(key: &str, path: &str, wanted: i64, fresh: bool) -> Result<shared::Pages, String> {
    let mark = if path.contains('?') { '&' } else { '?' };
    let load = |page: i64, _| {
        let path = format!("{path}{mark}page={page}");
        async move { ask(key, &path, fresh).await }
    };
    shared::pages(wanted, load, |answer, page| number(&answer["total_pages"]) > page).await
}

// ---- Search ----

async fn search(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let path = if query.is_empty() { "trending/all/day".to_owned() } else { format!("search/multi?query={}", sdk::encode_component(&query)) };
    let found = match paged(key, &path, shared::wanted(state), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search TMDB", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = entries(&mut view, &found.rows("results"), None, false, std::slice::from_ref(&refresh));
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "Nothing found", "Try another title", &[refresh], None)
    } else {
        let title = if query.is_empty() { "Trending Today".to_owned() } else { format!("Results for “{query}”") };
        let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Movie or TV show"});
        shared::finish(state, view, "The Movie Database", ui::node("List", props, vec![ui::section(&title, rows)]))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

// ---- Charts ----

async fn chart(ctx: &ExtensionContext, key: &str, command: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let saved = shared::choices(ctx).await;
    let kind = if command != "upcoming-movies" && saved["kind"] == "tv" { "tv" } else { "movie" };
    let (path, title) = match (command, kind) {
        ("upcoming-movies", _) => ("movie/upcoming", "Upcoming Movies"),
        ("top-rated", "tv") => ("tv/top_rated", "Top Rated TV Shows"),
        ("top-rated", _) => ("movie/top_rated", "Top Rated Movies"),
        (_, "tv") => ("tv/airing_today", "TV Shows on Air Today"),
        _ => ("movie/now_playing", "Movies in Theaters"),
    };
    let found = match paged(key, path, shared::wanted(state), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the list", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut props = json!({"columns": 5, "aspectRatio": "2/3", "fit": "fill", "searchBarPlaceholder": "Filter the loaded titles"});
    if command != "upcoming-movies" {
        props["searchBarAccessory"] = shared::menu(&mut view, "Show", kind, "keep", json!({"key": "kind"}), &[("movie", "Movies"), ("tv", "TV Shows")]);
    }
    let mut tiles: Vec<Value> = vec![];
    for (index, entry) in found.rows("results").iter().enumerate().filter(|(_, entry)| number(&entry["id"]) > 0) {
        let mut actions = title_actions(&mut view, entry, kind, false);
        actions.push(refresh.clone());
        // Titles that are not out yet have no rating, so the day matters there.
        let date = date_of(entry);
        let when = if command == "upcoming-movies" { shared::day(&date) } else { shared::year(&date) };
        let subtitle = [when, rating(entry)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        tiles.push(shared::tile(&format!("title-{index}"), &name_of(entry), &subtitle, &image(&entry["poster_path"], "w342"), "🎬", &actions));
    }
    let mut reply = if tiles.is_empty() {
        shared::notice(state, view, "Nothing here", "TMDB has no titles in this list right now", &[refresh], Some(props["searchBarAccessory"].take()).filter(|menu| !menu.is_null()))
    } else {
        shared::finish(state, view, title, ui::node("Grid", props, tiles))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

// ---- One title ----

async fn title_screen(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (kind, id) = (kind_of(&screen["kind"]).unwrap_or("movie"), number(&screen["id"]));
    let page = format!("{SITE}/{kind}/{id}");
    let found = match ask(key, &format!("{kind}/{id}?append_to_response=watch%2Fproviders,external_ids"), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the title", &reason, &page)),
    };
    let name = name_of(&found);
    let mut text = format!("# {}\n\n", ui::escape_markdown(&name));
    let tagline = shared::show(&found["tagline"]);
    if !tagline.is_empty() {
        text.push_str(&format!("*{}*\n\n", ui::escape_markdown(&tagline)));
    }
    text.push_str(&shared::figure(&image(&found["backdrop_path"], "w780")));
    text.push_str(&ui::escape_markdown(&shared::prose(&found["overview"], 5000)));
    let offers = &found["watch/providers"]["results"]["US"];
    let streams: Vec<String> = shared::list(&offers["flatrate"]).iter().map(|offer| shared::show(&offer["provider_name"])).filter(|name| !name.is_empty()).collect();
    let money = |field: &str| Some(number(&found[field])).filter(|n| *n > 0).map(|n| format!("${}", shared::thousands(n))).unwrap_or_default();
    let some = |field: &str| Some(number(&found[field])).filter(|n| *n > 0).map(shared::thousands).unwrap_or_default();
    let mut facts = shared::labels(
        "Detail",
        &[
            ("Rating", rating_with_votes(&found)),
            (if kind == "tv" { "First Aired" } else { "Released" }, shared::day(&date_of(&found))),
            ("Last Aired", shared::day(&shared::show(&found["last_air_date"]))),
            ("Status", shared::show(&found["status"])),
            ("Runtime", shared::runtime(number(&found["runtime"]))),
            ("Seasons", some("number_of_seasons")),
            ("Episodes", some("number_of_episodes")),
            ("Networks", shared::joined(&found["networks"])),
            ("Created By", shared::joined(&found["created_by"])),
            ("Budget", money("budget")),
            ("Revenue", money("revenue")),
            ("Streaming in the US", streams.join(", ")),
        ],
    );
    facts.extend(shared::tags("Detail", "Genres", &shared::names(&found["genres"])));
    let mut view = ui::View::default();
    let mut actions = title_actions(&mut view, &found, kind, false);
    actions.remove(0);
    let imdb = [&found["imdb_id"], &found["external_ids"]["imdb_id"]].iter().map(|id| shared::id(id)).find(|id| id.starts_with("tt"));
    let links = [
        ("Homepage", web::safe_link(ui::text(&found, "homepage"))),
        ("IMDb", imdb.map(|id| format!("https://www.imdb.com/title/{id}/"))),
        ("Where to Watch", web::safe_link(ui::text(offers, "link"))),
    ];
    for (label, link) in links.into_iter().filter_map(|(label, link)| Some((label, link?))) {
        facts.extend(shared::link_row("Detail", label, "", &link));
        actions.push(view.action(&format!("Open {label}"), "open", link));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    Ok(shared::finish(state, view, &name, shared::detail(&text, facts, &actions)))
}

async fn images(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (kind, id) = (kind_of(&screen["kind"]).unwrap_or("movie"), number(&screen["id"]));
    let posters = screen["what"] == "posters";
    let what = if posters { "posters" } else { "backdrops" };
    let path = format!("{kind}/{id}/images");
    let (found, languages) = tokio::join!(ask(key, &path, fresh), ask(key, "configuration/languages", false));
    let found = match found {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the images", &reason, SITE)),
    };
    let all = shared::list(&found[what]);
    // Without the names the codes still work as a filter.
    let name = |code: &str| {
        let known = languages.as_ref().ok().and_then(|all| shared::list(all).iter().find(|l| l["iso_639_1"] == code).map(|l| shared::show(&l["english_name"])));
        known.filter(|name| !name.is_empty()).unwrap_or_else(|| code.to_uppercase())
    };
    let mut codes: Vec<(String, String)> = vec![];
    for image in all {
        let code = shared::id(&image["iso_639_1"]);
        if !code.is_empty() && codes.iter().all(|(known, _)| *known != code) {
            codes.push((code.clone(), name(&code)));
        }
    }
    codes.sort_by(|a, b| a.1.cmp(&b.1));
    let mut options = vec![("all", "All Languages")];
    if all.iter().any(|image| shared::id(&image["iso_639_1"]).is_empty()) {
        options.push(("none", "No Text"));
    }
    options.extend(codes.iter().map(|(code, name)| (code.as_str(), name.as_str())));
    let chosen = Some(ui::text(&screen, "language")).filter(|code| options.iter().any(|(known, _)| known == code)).unwrap_or("all");
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Language", chosen, "set", json!({"$": "language", "pages": 1}), &options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let fitting: Vec<&Value> = all
        .iter()
        .filter(|image| {
            let code = shared::id(&image["iso_639_1"]);
            chosen == "all" || code == chosen || (chosen == "none" && code.is_empty())
        })
        .collect();
    let shown = IMAGES.saturating_mul(usize::try_from(shared::wanted(state)).unwrap_or(1));
    let mut tiles = vec![];
    for (index, entry) in fitting.iter().take(shown).enumerate() {
        let full = image(&entry["file_path"], "original");
        if full.is_empty() {
            continue;
        }
        let actions = [view.action("Open Full Size", "open", full.as_str()), view.action("Copy Link", "copy", full), refresh.clone()];
        let size = format!("{} × {}", number(&entry["width"]), number(&entry["height"]));
        tiles.push(shared::tile(&format!("image-{index}"), &size, "", &image(&entry["file_path"], if posters { "w342" } else { "w300" }), "🖼️", &actions));
    }
    let title = if posters { "Posters" } else { "Backdrops" };
    if tiles.is_empty() {
        return Ok(shared::notice(state, view, &format!("No {what} found"), "TMDB has none in this language", &[refresh], Some(menu)));
    }
    let more = fitting.len() > shown;
    let (columns, shape) = if posters { (5, "2/3") } else { (3, "16/9") };
    let props = json!({"columns": columns, "aspectRatio": shape, "fit": "fill", "searchBarAccessory": menu, "pagination": {"hasMore": more}});
    Ok(shared::finish(state, view, title, ui::node("Grid", props, tiles)))
}

// ---- TV shows ----

async fn shows(ctx: &ExtensionContext, key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let store = sdk::read_store(ctx, RECENT).await.unwrap_or_default();
    let recent: Vec<Value> = if query.is_empty() { shared::list(&store["items"]).to_vec() } else { vec![] };
    let path = if query.is_empty() { "trending/tv/day".to_owned() } else { format!("search/tv?query={}", sdk::encode_component(&query)) };
    let found = match paged(key, &path, shared::wanted(state), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search TV shows", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let extra = [view.action("Show Current Season from Settings", "current", Value::Null), view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    let mut sections = vec![];
    let mut rows = vec![];
    for (index, show) in recent.iter().enumerate() {
        let mut actions = title_actions(&mut view, show, "tv", true);
        actions.push(view.action("Remove from Recent Shows", "forget", show["id"].clone()));
        actions.extend(extra.clone());
        rows.push(entry_row(&format!("recent-{index}"), show, "tv", &actions));
    }
    if !rows.is_empty() {
        sections.push(ui::section("Recent Shows", rows));
    }
    let rows = entries(&mut view, &found.rows("results"), Some("tv"), true, &extra);
    if !rows.is_empty() {
        let title = if query.is_empty() { "Trending Today".to_owned() } else { format!("Results for “{query}”") };
        sections.push(ui::section(&title, rows));
    }
    let mut reply = if sections.is_empty() {
        shared::notice(state, view, "No TV shows found", "Try another title", &extra, None)
    } else {
        let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "TV show"});
        shared::finish(state, view, "Get Episode Info", ui::node("List", props, sections))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

/// Remembers a show when its seasons are opened.
async fn remember(ctx: &ExtensionContext, key: &str, id: i64) {
    let Ok(show) = ask(key, &format!("tv/{id}"), false).await else { return };
    let mut entry = json!({});
    for field in ["id", "name", "original_name", "poster_path", "backdrop_path", "overview", "first_air_date", "last_air_date", "vote_average", "vote_count"] {
        entry[field] = show[field].clone();
    }
    // The seasons open anyway, so a full disk is no reason to report a failure.
    let _ = change_recent(ctx, id, Some(entry)).await;
}

async fn change_recent(ctx: &ExtensionContext, id: i64, entry: Option<Value>) -> CoreResult {
    sdk::update_store(ctx, RECENT, move |store| {
        let mut items = shared::list(&store["items"]).to_vec();
        items.retain(|item| number(&item["id"]) != id);
        if let Some(entry) = entry {
            items.insert(0, entry);
            items.truncate(RECENT_KEPT);
        }
        store["items"] = json!(items);
        Ok(())
    })
    .await
}

/// The numbers of the seasons, and their names.
fn season_list(show: &Value) -> Vec<(i64, String)> {
    let read = |season: &Value| {
        let number = shared::int(&season["season_number"]).filter(|n| *n >= 0)?;
        Some((number, Some(shared::show(&season["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| format!("Season {number}"))))
    };
    shared::list(&show["seasons"]).iter().filter_map(read).take(200).collect()
}

/// The neighbour of `now` in a list that begins again after its end.
fn neighbour(all: &[i64], now: i64, forward: bool) -> Option<i64> {
    let at = all.iter().position(|n| *n == now)?;
    let next = if forward { (at + 1) % all.len() } else { (at + all.len() - 1) % all.len() };
    all.get(next).copied().filter(|n| *n != now)
}

async fn seasons(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let (screen, query) = (shared::top(state), shared::query(state));
    let id = number(&screen["id"]);
    let show = match ask(key, &format!("tv/{id}"), fresh).await {
        Ok(show) => show,
        Err(reason) => return Ok(shared::failed(state, "Could not load the seasons", &reason, &format!("{SITE}/tv/{id}"))),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut tiles = vec![];
    for (season, name) in season_list(&show) {
        if !shared::matches(&query, &[&name, &season.to_string()]) {
            continue;
        }
        let raw = shared::list(&show["seasons"]).iter().find(|s| s["season_number"] == season).cloned().unwrap_or_default();
        let link = format!("{SITE}/tv/{id}/season/{season}");
        let actions = [
            view.action("Show Episodes", "push", json!({"screen": "episodes", "id": id, "season": season, "q": "", "filter": "none"})),
            view.action("Open in TMDB", "open", link.as_str()),
            view.action("Copy Link", "copy", link),
            refresh.clone(),
        ];
        let episodes = shared::int(&raw["episode_count"]).map(|n| shared::count(n, "episode")).unwrap_or_default();
        let subtitle = [shared::year(&date_of(&raw)), episodes].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        tiles.push(shared::tile(&format!("season-{season}"), &name, &subtitle, &image(&raw["poster_path"], "w342"), "📺", &actions));
    }
    if tiles.is_empty() {
        return Ok(shared::notice(state, view, "No seasons found", "Try another season number or name", &[refresh], None));
    }
    let props = json!({"columns": 5, "aspectRatio": "2/3", "fit": "fill", "searchBarPlaceholder": "Filter seasons"});
    Ok(shared::finish(state, view, &format!("{}: Seasons", name_of(&show)), ui::node("Grid", props, tiles)))
}

async fn episodes(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let (screen, query) = (shared::top(state), shared::query(state));
    let (id, season) = (number(&screen["id"]), number(&screen["season"]));
    let page = format!("{SITE}/tv/{id}/season/{season}");
    let (show_path, path) = (format!("tv/{id}"), format!("tv/{id}/season/{season}"));
    let (show, found) = tokio::join!(ask(key, &show_path, false), ask(key, &path, fresh));
    let found = match found {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the episodes", &reason, &page)),
    };
    // Without the show only its name and the way to the other seasons are missing.
    let show = show.unwrap_or_default();
    let all: Vec<i64> = season_list(&show).into_iter().map(|(number, _)| number).collect();
    let mut view = ui::View::default();
    let mut common = vec![];
    for (label, forward) in [("Next Season", true), ("Previous Season", false)] {
        if let Some(to) = neighbour(&all, season, forward) {
            common.push(view.action(label, "set", json!({"season": to, "q": ""})));
        }
    }
    common.push(view.action("Refresh", "refresh", Value::Null));
    let mut rows = vec![];
    for (index, episode) in shared::list(&found["episodes"]).iter().take(500).enumerate() {
        let (at, name) = (number(&episode["episode_number"]), name_of(episode));
        let label = format!("{at}. {name}");
        if !shared::matches(&query, &[&label]) {
            continue;
        }
        let link = format!("{page}/episode/{at}");
        let mut actions = vec![
            view.action("Show Episode", "push", json!({"screen": "episode", "id": id, "season": season, "episode": at})),
            view.action("Open in TMDB", "open", link.as_str()),
            view.action("Copy Link", "copy", link),
        ];
        actions.extend(common.clone());
        let mut row = shared::row(&format!("episode-{index}"), &label, "", &image(&episode["still_path"], "w300"), &[rating(episode)], &actions);
        let text = format!("{}{}", shared::figure(&image(&episode["still_path"], "w500")), ui::escape_markdown(&shared::prose(&episode["overview"], 3000)));
        shared::aside(&mut row, &text, shared::labels(ASIDE, &episode_facts(episode)));
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No episodes found", "TMDB has none for this season or search", &common, None));
    }
    let title = format!("{}: {}", if show.is_null() { "Episodes".into() } else { name_of(&show) }, name_of(&found));
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter episodes"});
    Ok(shared::finish(state, view, &title, ui::node("List", props, rows)))
}

fn episode_facts(episode: &Value) -> [(&'static str, String); 5] {
    [
        ("Season", number(&episode["season_number"]).to_string()),
        ("Episode", number(&episode["episode_number"]).to_string()),
        ("Aired", shared::day(&date_of(episode))),
        ("Runtime", shared::runtime(number(&episode["runtime"]))),
        ("Rating", rating_with_votes(episode)),
    ]
}

async fn episode(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (id, season, at) = (number(&screen["id"]), number(&screen["season"]), number(&screen["episode"]));
    let page = format!("{SITE}/tv/{id}/season/{season}/episode/{at}");
    let (path, list_path) = (format!("tv/{id}/season/{season}/episode/{at}"), format!("tv/{id}/season/{season}"));
    let (found, list) = tokio::join!(ask(key, &path, fresh), ask(key, &list_path, false));
    let found = match found {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the episode", &reason, &page)),
    };
    let all: Vec<i64> = list.map(|list| shared::list(&list["episodes"]).iter().map(|e| number(&e["episode_number"])).collect()).unwrap_or_default();
    let name = name_of(&found);
    let text = format!(
        "# {}\n\n{}{}",
        ui::escape_markdown(&name),
        shared::figure(&image(&found["still_path"], "w500")),
        ui::escape_markdown(&shared::prose(&found["overview"], 5000))
    );
    let mut facts = shared::labels("Detail", &episode_facts(&found));
    let crew = |job: &str| {
        let people = shared::list(&found["crew"]).iter().filter(|person| person["job"] == job).map(|person| shared::show(&person["name"]));
        people.take(5).collect::<Vec<_>>().join(", ")
    };
    let guests: Vec<String> = shared::names(&found["guest_stars"]).into_iter().take(8).collect();
    facts.extend(shared::labels("Detail", &[("Director", crew("Director")), ("Writer", crew("Writer")), ("Guest Stars", guests.join(", "))]));
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open in TMDB", "open", page.as_str())];
    for (label, forward) in [("Next Episode", true), ("Previous Episode", false)] {
        if let Some(to) = neighbour(&all, at, forward) {
            actions.push(view.action(label, "set", json!({"episode": to})));
        }
    }
    actions.push(view.action("Copy Title", "copy", name.as_str()));
    actions.push(view.action("Copy Link", "copy", page));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    Ok(shared::finish(state, view, &name, shared::detail(&text, facts, &actions)))
}

/// The season named in the settings: the show is a TMDB number or a name to look for.
async fn current(key: &str, payload: &Value) -> Result<Value, String> {
    let (show, season) = (shared::preference(payload, "currShow"), shared::preference(payload, "currShowSeason"));
    let season = season.parse::<i64>().ok().filter(|n| (0..=10_000).contains(n));
    let (false, Some(season)) = (show.is_empty(), season) else {
        return Err("Set the current show and the number of its season in the settings of this command".into());
    };
    let id = match show.parse::<i64>() {
        Ok(id) => id,
        Err(_) => {
            let found = ask(key, &format!("search/tv?query={}&page=1", sdk::encode_component(&show)), false).await?;
            shared::list(&found["results"]).first().map(|show| number(&show["id"])).unwrap_or(0)
        }
    };
    if id <= 0 {
        return Err(format!("TMDB knows no show called “{}”", shared::clip(&show, 60)));
    }
    Ok(json!({"screen": "episodes", "id": id, "season": season, "q": "", "filter": "none"}))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = shared::key(payload, "apiKey");
    let root = match command {
        "search" => json!({"screen": "search", "q": ""}),
        "get-episode-info" => json!({"screen": "shows", "q": ""}),
        _ => json!({"screen": "chart"}),
    };
    let mut fresh = false;
    match (shared::step(ctx, op, payload, state, root).await?, &key) {
        (Step::Show { fresh: again }, _) => fresh = again,
        (Step::Done(reply), _) => return Ok(reply),
        (Step::Verb(verb, data), Some(key)) => match verb.as_str() {
            "seasons" => {
                let id = number(&data["id"]);
                if command == "get-episode-info" {
                    remember(ctx, key, id).await;
                }
                shared::push(state, json!({"screen": "seasons", "id": id, "q": "", "filter": "none"}));
            }
            "forget" => {
                change_recent(ctx, number(&data), None).await?;
            }
            _ => {
                let screen = current(key, payload).await?;
                shared::push(state, screen);
            }
        },
        (Step::Verb(..), None) => {}
    }
    let Some(key) = key else {
        let text = "TMDB gives every account a free API key. Paste it in the extension settings.";
        return Ok(shared::needs_key(state, "Add your TMDB API key", text, "https://www.themoviedb.org/settings/api"));
    };
    match ui::text(&shared::top(state), "screen") {
        "search" => search(&key, state, fresh).await,
        "shows" => shows(ctx, &key, state, fresh).await,
        "title" => title_screen(&key, state, fresh).await,
        "images" => images(&key, state, fresh).await,
        "seasons" => seasons(&key, state, fresh).await,
        "episodes" => episodes(&key, state, fresh).await,
        "episode" => episode(&key, state, fresh).await,
        _ => chart(ctx, &key, command, state, fresh).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbours_go_round_in_a_circle() {
        let all = [0, 1, 2, 5];
        assert_eq!([neighbour(&all, 5, true), neighbour(&all, 0, false), neighbour(&all, 2, true)], [Some(0), Some(5), Some(5)]);
        assert_eq!([neighbour(&all, 9, true), neighbour(&[], 1, true), neighbour(&[1], 1, true)], [None, None, None]);
    }

    #[test]
    fn pictures_come_only_from_the_service() {
        assert_eq!(image(&json!("/aB1.jpg"), "w200"), "https://image.tmdb.org/t/p/w200/aB1.jpg");
        for bad in [json!(null), json!(""), json!("aB1.jpg"), json!("/a?b"), json!("/../я.jpg"), json!(5)] {
            assert_eq!(image(&bad, "w200"), "", "{bad}");
        }
    }

    #[test]
    fn odd_entries_do_not_break_a_row() {
        for entry in [json!(null), json!({}), json!({"id": -1, "vote_average": "x", "release_date": "скоро", "overview": 7}), json!([1])] {
            entry_row("k", &entry, "movie", &[]);
            assert_eq!((name_of(&entry).as_str(), rating_with_votes(&entry).as_str()), ("Untitled", "Not rated"));
        }
        let show = json!({"id": 1, "name": "Тьма 🕳️", "vote_average": 8.44, "vote_count": 1200, "first_air_date": "2017-12-01"});
        assert_eq!((name_of(&show).as_str(), rating_with_votes(&show).as_str()), ("Тьма 🕳️", "★ 8.4 (1,200 votes)"));
        assert_eq!(season_list(&json!({"seasons": [{"season_number": 0, "name": "Specials"}, {"season_number": 1}, {"name": "x"}]})), [(0, "Specials".to_owned()), (1, "Season 1".to_owned())]);
    }
}
