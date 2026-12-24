//! Plex: the libraries of the user's own Plex Media Server and what is playing on it.
use crate::shared::{self, Gallery, Pages, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PAGE: i64 = 60;

const SORTS: [(&str, &str); 14] = [
    ("title:asc", "Title (A-Z)"),
    ("title:desc", "Title (Z-A)"),
    ("year:desc", "Year (Newest)"),
    ("year:asc", "Year (Oldest)"),
    ("addedAt:desc", "Recently Added"),
    ("addedAt:asc", "Added First"),
    ("rating:desc", "Critic Rating"),
    ("audienceRating:desc", "Audience Rating"),
    ("duration:asc", "Duration (Shortest)"),
    ("duration:desc", "Duration (Longest)"),
    ("viewOffset:desc", "In Progress"),
    ("lastViewedAt:desc", "Recently Watched"),
    ("viewCount:desc", "Most Watched"),
    ("random", "Random"),
];

// ---- The server ----

struct Server {
    base: String,
    token: String,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, String> {
        let base = shared::base_address(&shared::preference(payload, "plexBaseUrl"))?;
        let token = shared::key(payload, "plexToken").ok_or("Add your Plex token in the extension settings.")?;
        Ok(Self { base, token })
    }

    /// The token only travels in a header, never in an address.
    fn request(&self, path: &str) -> web::Request {
        web::Request::get(format!("{}{path}", self.base)).header("X-Plex-Token", &self.token).header("Accept", "application/json").allow_http()
    }

    async fn ask(&self, path: &str, fresh: bool) -> Result<Arc<Value>, String> {
        let load = async {
            let answer = self.request(path).json().await.map_err(|reason| match reason.contains("invalid JSON") {
                true => "The answer is not from Plex. Check the server address in the extension settings.".to_owned(),
                false => reason,
            })?;
            Ok(answer["MediaContainer"].clone())
        };
        shared::cached(&self.name(path), fresh, load).await
    }

    fn name(&self, path: &str) -> String {
        shared::account_key(&self.token, &format!("{}{path}", self.base))
    }

    fn poster(&self, thumb: &str) -> String {
        format!("/photo/:/transcode?width=200&height=300&minSize=1&upscale=1&url={}", sdk::encode_component(thumb))
    }

    /// Loads pictures here, because the app must not see an address that needs the token.
    async fn posters<'a>(&self, thumbs: impl Iterator<Item = &'a str>) {
        let paths = thumbs.filter(|thumb| thumb.starts_with('/')).map(|thumb| self.poster(thumb));
        shared::fetch_pictures(paths.map(|path| (self.name(&path), self.request(&path))).take(80).collect()).await;
    }

    fn shown(&self, gallery: &mut Gallery, thumb: &str) -> String {
        gallery.show(&self.name(&self.poster(thumb)))
    }

    /// The page of an entry in Plex's own web app, which wants to know the server's identity.
    async fn page(&self, id: &str) -> String {
        let identity = self.ask("/identity", false).await.map(|answer| shared::id(&answer["machineIdentifier"])).unwrap_or_default();
        if identity.is_empty() || id.is_empty() {
            return format!("{}/web/index.html", self.base);
        }
        format!("{}/web/index.html#!/server/{identity}/details?key=%2Flibrary%2Fmetadata%2F{id}", self.base)
    }
}

// ---- What an entry says ----

fn tagged(entry: &Value, key: &str, most: usize) -> Vec<String> {
    shared::list(&entry[key]).iter().map(|tag| shared::show(&tag["tag"])).filter(|text| !text.is_empty()).take(most).collect()
}

fn when(entry: &Value, key: &str) -> String {
    let date = shared::int(&entry[key]).filter(|s| *s > 0).and_then(|s| chrono::DateTime::from_timestamp(s, 0));
    date.map(|date| date.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string()).unwrap_or_default()
}

fn length(entry: &Value) -> String {
    shared::int(&entry["duration"]).map(|ms| shared::runtime(ms / 60_000)).unwrap_or_default()
}

/// Whether something was watched, and how much of it.
fn progress(entry: &Value) -> String {
    let number = |key: &str| shared::int(&entry[key]).unwrap_or(0);
    let (offset, duration) = (number("viewOffset"), number("duration"));
    let (seen, all) = (number("viewedLeafCount"), number("leafCount"));
    if offset > 0 && duration > 0 {
        format!("In progress ({}%)", (offset.saturating_mul(100) / duration).clamp(1, 99))
    } else if all > 0 && seen > 0 && seen < all {
        format!("{seen} of {all} watched")
    } else if number("viewCount") > 0 || (all > 0 && seen >= all) {
        "Watched".into()
    } else {
        String::new()
    }
}

fn score(entry: &Value, key: &str) -> String {
    shared::num(&entry[key]).map(|n| format!("{n:.1}")).unwrap_or_default()
}

/// The year, and whatever the list is sorted by.
fn subtitle(entry: &Value, sort: &str) -> String {
    let with = |glyph: &str, text: String| if text.is_empty() { text } else { format!("{glyph} {text}") };
    let extra = match sort.split(':').next().unwrap_or_default() {
        "rating" => with("⭐", score(entry, "rating")),
        "audienceRating" => with("🍿", score(entry, "audienceRating")),
        "duration" => with("⌛", length(entry)),
        "addedAt" => when(entry, "addedAt"),
        "lastViewedAt" => when(entry, "lastViewedAt"),
        "viewOffset" | "viewCount" => progress(entry),
        _ => String::new(),
    };
    [shared::show(&entry["year"]), extra].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")
}

// ---- Screens ----

fn glyph(kind: &str) -> &'static str {
    match kind {
        "movie" => "🎬",
        "show" | "season" | "episode" => "📺",
        "artist" | "album" | "track" => "🎵",
        "photo" => "🖼️",
        _ => "📁",
    }
}

async fn libraries(server: &Server, sort: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let found = match server.ask("/library/sections", fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load your libraries", &reason, "")),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let site = view.action("Open Plex in Browser", "open", format!("{}/web/index.html", server.base));
    let mut rows = vec![];
    for library in shared::list(&found["Directory"]) {
        let (key, title, kind) = (shared::id(&library["key"]), shared::show(&library["title"]), shared::show(&library["type"]));
        if key.is_empty() || title.is_empty() {
            continue;
        }
        let screen = json!({"screen": "entries", "key": key, "title": title, "sort": sort, "q": ""});
        let actions = [view.action("Browse Library", "push", screen), site.clone(), refresh.clone()];
        let language = shared::show(&library["language"]);
        rows.push(shared::row(&format!("library-{key}"), &title, "", glyph(&kind), &[language, kind], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No libraries found", "This Plex server has no libraries that you can see", &[refresh, site], None));
    }
    Ok(shared::finish(state, view, "Plex Libraries", ui::node("List", json!({"searchBarPlaceholder": "Filter libraries"}), rows)))
}

async fn load_entries(server: &Server, key: &str, sort: &str, query: &str, wanted: i64, fresh: bool) -> Result<Pages, String> {
    let title = if query.is_empty() { String::new() } else { format!("&title={}", sdk::encode_component(query)) };
    let load = |page: i64, _| {
        let start = (page - 1) * PAGE;
        let path = format!("/library/sections/{key}/all?sort={sort}{title}&X-Plex-Container-Start={start}&X-Plex-Container-Size={PAGE}");
        async move { server.ask(&path, fresh).await }
    };
    // Every random page is drawn anew, so a second one would repeat entries of the first.
    let more = |page: &Value, number: i64| {
        let all = shared::int(&page["totalSize"]).unwrap_or(0);
        sort != "random" && all > number * PAGE && !shared::list(&page["Metadata"]).is_empty()
    };
    shared::pages(wanted, load, more).await
}

async fn entries(server: &Server, saved: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let (screen, query) = (shared::top(state), shared::query(state));
    let sort = SORTS.iter().map(|(sort, _)| *sort).find(|sort| screen["sort"] == *sort).unwrap_or("title:asc");
    let found = match load_entries(server, ui::text(&screen, "key"), sort, &query, shared::wanted(state), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the library", &reason, "")),
    };
    let all = found.rows("Metadata");
    // A server may ignore the size of a page.
    let all = &all[..all.len().min(1000)];
    server.posters(all.iter().map(|entry| ui::text(entry, "thumb"))).await;
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Sort By", sort, "set", json!({"$": "sort", "pages": 1}), &SORTS);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut common = vec![refresh];
    if sort != saved {
        common.push(view.action("Use This Order by Default", "default", sort));
    }
    let mut gallery = Gallery::new();
    let mut tiles = vec![];
    for (index, entry) in all.iter().enumerate() {
        let (id, title) = (shared::id(&entry["ratingKey"]), shared::show(&entry["title"]));
        if id.is_empty() || title.is_empty() {
            continue;
        }
        let mut actions = vec![
            view.action("Show Details", "push", json!({"screen": "entry", "id": id})),
            view.action("Open in Plex", "page", id.as_str()),
            view.action("Copy Title", "copy", title.as_str()),
        ];
        actions.extend(common.clone());
        let picture = server.shown(&mut gallery, ui::text(entry, "thumb"));
        tiles.push(shared::tile(&format!("entry-{index}"), &title, &subtitle(entry, sort), &picture, glyph(ui::text(entry, "type")), &actions));
    }
    let title = ui::text(&screen, "title").to_owned();
    let mut reply = if tiles.is_empty() {
        let text = if query.is_empty() { "This library is empty" } else { "No title in this library matches" };
        shared::notice(state, view, "Nothing found", text, &common, Some(menu))
    } else {
        let props = json!({"columns": 5, "aspectRatio": "2/3", "searchBarPlaceholder": "Search titles", "searchBarAccessory": menu});
        shared::finish(state, view, &title, ui::node("Grid", props, tiles))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

async fn entry(server: &Server, state: &mut Value, fresh: bool) -> CoreResult {
    let id = shared::id(&shared::top(state)["id"]);
    let found = match server.ask(&format!("/library/metadata/{id}"), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the details", &reason, "")),
    };
    let Some(entry) = shared::list(&found["Metadata"]).first() else {
        return Ok(shared::failed(state, "Could not load the details", "Plex does not know this entry any more", ""));
    };
    server.posters(std::iter::once(ui::text(entry, "thumb"))).await;
    let title = shared::show(&entry["title"]);
    let film = matches!(ui::text(entry, "type"), "movie" | "show" | "season" | "episode");
    let mut text = format!("# {}\n\n", ui::escape_markdown(&title));
    let tagline = shared::show(&entry["tagline"]);
    if !tagline.is_empty() {
        text.push_str(&format!("*{}*\n\n", ui::escape_markdown(&tagline)));
    }
    text.push_str(&shared::figure(&server.shown(&mut Gallery::new(), ui::text(entry, "thumb"))));
    text.push_str(&ui::escape_markdown(&shared::prose(&entry["summary"], 5000)));
    let search = |site: &str| format!("{site}{}", sdk::encode_component(&title));
    let mut facts = shared::labels(
        "Detail",
        &[
            ("Year", shared::show(&entry["year"])),
            ("Critic Rating", score(entry, "rating")),
            ("Audience Rating", score(entry, "audienceRating")),
            ("Duration", length(entry)),
            ("Content Rating", shared::show(&entry["contentRating"])),
            ("Status", progress(entry)),
            ("Last Watched", when(entry, "lastViewedAt")),
            ("Added", when(entry, "addedAt")),
            ("Director", tagged(entry, "Director", 3).join(", ")),
            ("Cast", tagged(entry, "Role", 5).join(", ")),
            ("Writer", tagged(entry, "Writer", 3).join(", ")),
            ("Studio", shared::show(&entry["studio"])),
        ],
    );
    facts.extend(shared::tags("Detail", "Genres", &tagged(entry, "Genre", 12)));
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open in Plex", "page", id.as_str())];
    if film {
        for (name, link) in [("IMDb", search("https://www.imdb.com/find/?q=")), ("TMDB", search("https://www.themoviedb.org/search?query="))] {
            facts.extend(shared::link_row("Detail", name, "Search", &link));
            actions.push(view.action(&format!("Search on {name}"), "open", link));
        }
    }
    actions.push(view.action("Copy Title", "copy", title.as_str()));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    Ok(shared::finish(state, view, &title, shared::detail(&text, facts, &actions)))
}

async fn sessions(server: &Server, state: &mut Value, fresh: bool) -> CoreResult {
    let found = match server.ask("/status/sessions", fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the sessions", &reason, "")),
    };
    let all = shared::list(&found["Metadata"]);
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, session) in all.iter().take(100).enumerate() {
        // An episode or a track says little without its show or artist.
        let title = [shared::show(&session["grandparentTitle"]), shared::show(&session["title"])].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        let player = &session["Player"];
        let device = [shared::show(&player["title"]), shared::show(&player["device"])].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
        let state = shared::show(&player["state"]);
        let icon = match state.as_str() {
            "playing" => "▶️",
            "paused" => "⏸️",
            "buffering" => "⏳",
            _ => "📺",
        };
        let actions = [view.action("Open in Plex", "page", shared::id(&session["ratingKey"])), view.action("Copy Title", "copy", title.as_str()), refresh.clone()];
        rows.push(shared::row(&format!("session-{index}"), &title, &shared::show(&session["User"]["title"]), icon, &[device, state, percent(session)], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "Nothing is playing", "Active sessions on your server appear here", &[refresh], None));
    }
    Ok(shared::finish(state, view, "Plex Sessions", ui::node("List", json!({"searchBarPlaceholder": "Filter sessions"}), rows)))
}

fn percent(session: &Value) -> String {
    match (shared::int(&session["viewOffset"]), shared::int(&session["duration"])) {
        (Some(at), Some(all)) if at >= 0 && all > 0 => format!("{}%", (at.saturating_mul(100) / all).clamp(0, 100)),
        _ => String::new(),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let server = Server::new(payload);
    let mut fresh = false;
    if op == "extension:refresh-session" && command == "sessions" && state["nav"].is_array() {
        fresh = true;
    } else {
        match shared::step(ctx, op, payload, state, json!({"screen": command})).await? {
            Step::Show { fresh: again } => fresh = again,
            Step::Verb(verb, data) if verb == "page" => {
                let page = server?.page(data.as_str().unwrap_or_default()).await;
                return ui::open_url(ctx, &page).await;
            }
            Step::Verb(_, data) => shared::choose(ctx, "sort", data).await.map(|_| ())?,
            Step::Done(reply) => return Ok(reply),
        }
    }
    let server = match server {
        Ok(server) => server,
        Err(reason) => return Ok(shared::failed(state, "Set up Plex", &reason, "")),
    };
    // What plays is only interesting as it is now.
    if command == "sessions" {
        return sessions(&server, state, true).await;
    }
    let saved = shared::choices(ctx).await;
    let saved = SORTS.iter().map(|(sort, _)| *sort).find(|sort| saved["sort"] == *sort).unwrap_or("title:asc");
    match shared::top(state)["screen"].as_str() {
        Some("entries") => entries(&server, saved, state, fresh).await,
        Some("entry") => entry(&server, state, fresh).await,
        _ => libraries(&server, saved, state, fresh).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_subtitle_follows_the_order() {
        let film = json!({"year": 1979, "rating": 8.94, "audienceRating": "9.1", "duration": 7_020_000, "viewOffset": 3_510_000});
        for (sort, expected) in [
            ("title:asc", "1979"),
            ("rating:desc", "1979 · ⭐ 8.9"),
            ("audienceRating:desc", "1979 · 🍿 9.1"),
            ("duration:asc", "1979 · ⌛ 1h 57m"),
            ("viewOffset:desc", "1979 · In progress (50%)"),
        ] {
            assert_eq!(subtitle(&film, sort), expected);
        }
        assert_eq!(subtitle(&Value::Null, "rating:desc"), "");
    }

    #[test]
    fn progress_covers_films_and_series() {
        assert_eq!(progress(&json!({"viewCount": 1})), "Watched");
        assert_eq!(progress(&json!({"leafCount": 10, "viewedLeafCount": 3})), "3 of 10 watched");
        assert_eq!(progress(&json!({"leafCount": 10, "viewedLeafCount": 10})), "Watched");
        assert_eq!(progress(&json!({"viewOffset": 5, "duration": 0})), "");
        assert_eq!((percent(&json!({"viewOffset": 1, "duration": 4})), percent(&json!({"duration": 0}))), ("25%".into(), String::new()));
        assert_eq!(when(&json!({"x": i64::MAX}), "x"), "");
        assert_eq!(tagged(&json!({"Genre": [{"tag": "Horror"}, {}, 5, {"tag": "Sci-Fi"}]}), "Genre", 5), ["Horror", "Sci-Fi"]);
    }

    #[test]
    fn the_token_is_not_part_of_an_address() {
        let server = Server::new(&json!({"preferences": {"plexBaseUrl": "http://nas:32400/", "plexToken": "s3cret"}})).unwrap();
        let request = server.request("/identity");
        assert_eq!(request.url, "http://nas:32400/identity");
        assert!(!server.name("/identity").contains("s3cret"));
        assert!(Server::new(&json!({"preferences": {"plexBaseUrl": "http://nas:32400"}})).is_err());
    }
}
