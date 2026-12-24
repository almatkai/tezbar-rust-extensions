//! RatingsDB: ratings from OMDb, streaming offers from WatchMode, and a watchlist on this computer.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const WATCHLIST: &str = "watchlist";
const KEY_PAGE: &str = "https://www.omdbapi.com/apikey.aspx";
const MOST_SEASONS: i64 = 40;

// ---- The two services ----

/// OMDb writes "N/A" where it has nothing.
fn given(value: &Value) -> String {
    Some(shared::show(value)).filter(|text| text != "N/A").unwrap_or_default()
}

/// The answer, or why there is none. `None` means that nothing was found.
fn read_omdb(status: u16, answer: Result<Value, String>) -> Result<Option<Value>, String> {
    let said = answer.as_ref().map(|answer| shared::show(&answer["Error"]).to_lowercase()).unwrap_or_default();
    if said.contains("limit") {
        return Err("The daily limit of your OMDb key is used up. Try again tomorrow.".into());
    }
    if status == 401 || said.contains("api key") {
        return Err("OMDb rejected the API key. Check it in the extension settings.".into());
    }
    let answer = answer?;
    match answer["Response"].as_str() {
        Some("True") => Ok(Some(answer)),
        _ if said.contains("not found") || said.contains("too many") || said.contains("incorrect imdb") => Ok(None),
        _ if said.is_empty() => Err("OMDb's answer could not be read".into()),
        _ => Err(format!("OMDb said: {}", shared::clip(&said, 200))),
    }
}

async fn omdb(key: &str, params: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let load = async {
        let reply = web::Request::get(format!("https://www.omdbapi.com/?{params}&apikey={}", sdk::encode_component(key))).send().await?;
        let status = reply.status;
        let answer = reply.json();
        if status != 401 && !(200..300).contains(&status) {
            reply.success()?;
        }
        Ok(read_omdb(status, answer)?.unwrap_or(Value::Null))
    };
    shared::cached(&shared::account_key(key, params), fresh, load).await
}

/// Where a title can be watched, each service once per kind of offer.
fn offers(answer: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for source in shared::list(&answer["sources"]) {
        let kind = match ui::text(source, "type") {
            "sub" => "Subscription",
            "free" => "Free",
            "tve" => "TV provider",
            "rent" => "Rent",
            "buy" | "purchase" => "Buy",
            _ => continue,
        };
        let (name, link) = (shared::show(&source["name"]), web::safe_link(ui::text(source, "web_url")));
        if name.is_empty() || out.iter().any(|known| known["name"] == name && known["kind"] == kind) {
            continue;
        }
        let price = shared::num(&source["price"]).filter(|n| *n > 0.0).map(|n| format!("{n:.2}")).unwrap_or_default();
        out.push(json!({"name": name, "kind": kind, "link": link, "price": price, "format": shared::show(&source["format"]), "seasons": source["seasons"]}));
    }
    out
}

async fn streaming(key: &str, id: &str, region: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let params = format!("title/{id}/details?append_to_response=sources&regions={region}");
    let load = async {
        let reply = web::Request::get(format!("https://api.watchmode.com/v1/{params}&apiKey={}", sdk::encode_component(key))).send().await?;
        let answer = match reply.status {
            401 | 403 => return Err("WatchMode rejected the API key. Check it in the extension settings.".into()),
            402 | 429 => return Err("The limit of your WatchMode key is used up. Try again later.".into()),
            404 => Value::Null,
            _ => reply.success()?.json()?,
        };
        Ok(json!(offers(&answer)))
    };
    shared::cached(&shared::account_key(key, &params), fresh, load).await
}

// ---- What a title says ----

fn slug(title: &str, gap: char) -> String {
    let mut out = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with(gap) && c != '\'' && c != '’' {
            out.push(gap);
        }
    }
    out.trim_end_matches(gap).to_owned()
}

/// Pages about a title on other sites. Rotten Tomatoes and Metacritic build their addresses
/// from the title, so these two are a good guess.
fn sites(id: &str, title: &str, year: &str, series: bool) -> Vec<(&'static str, String)> {
    let words = sdk::encode_component(&format!("{title} {year}"));
    let mut out = vec![("IMDb", format!("https://www.imdb.com/title/{id}/")), ("YouTube Trailer", format!("https://www.youtube.com/results?search_query={words}%20trailer"))];
    let (tomato, critic) = (slug(title, '_'), slug(title, '-'));
    if !tomato.is_empty() {
        out.push(("Rotten Tomatoes", format!("https://www.rottentomatoes.com/{}/{tomato}", if series { "tv" } else { "m" })));
        out.push(("Metacritic", format!("https://www.metacritic.com/{}/{critic}/", if series { "tv" } else { "movie" })));
    }
    out.push(("Reddit", format!("https://www.reddit.com/search/?q={words}")));
    out.push(("Google", format!("https://www.google.com/search?q={words}")));
    out.push(("Cast on IMDb", format!("https://www.imdb.com/title/{id}/fullcredits/")));
    out
}

fn mark(rating: f64) -> &'static str {
    match rating {
        8.5.. => "🟩",
        7.5.. => "🟨",
        6.0.. => "🟧",
        _ => "🟥",
    }
}

/// Ratings per season, each a list of (episode, rating).
type Seasons = Vec<(i64, Vec<(i64, Option<f64>)>)>;

fn season(answer: &Value, number: i64) -> (i64, Vec<(i64, Option<f64>)>) {
    let read = |entry: &Value| Some((shared::int(&entry["Episode"]).filter(|n| (0..=2000).contains(n))?, shared::num(&entry["imdbRating"])));
    (number, shared::list(&answer["Episodes"]).iter().filter_map(read).take(500).collect())
}

/// One line per season, so that long shows stay readable.
fn graph(seasons: &Seasons) -> String {
    let mut out = String::new();
    for (number, episodes) in seasons.iter().filter(|(_, episodes)| !episodes.is_empty()) {
        let rated: Vec<f64> = episodes.iter().filter_map(|(_, rating)| *rating).collect();
        let average = if rated.is_empty() { String::new() } else { format!(" · average {:.1}", rated.iter().sum::<f64>() / rated.len() as f64) };
        out.push_str(&format!("### Season {number}{average}\n\n"));
        for part in episodes.chunks(10) {
            let heads: Vec<String> = part.iter().map(|(episode, _)| format!("E{episode}")).collect();
            let cells: Vec<String> = part.iter().map(|(_, rating)| rating.map_or("⬛ –".into(), |n| format!("{} {n:.1}", mark(n)))).collect();
            out.push_str(&format!("| {} |\n|{}\n| {} |\n\n", heads.join(" | "), " --- |".repeat(part.len()), cells.join(" | ")));
        }
    }
    out
}

/// The ratings as plain symbols, for a chat message.
fn shareable(title: &str, seasons: &Seasons) -> String {
    let mut out = format!("{title}\n");
    for (number, episodes) in seasons.iter().filter(|(_, episodes)| !episodes.is_empty()) {
        let marks: String = episodes.iter().map(|(_, rating)| rating.map_or("⬛", mark)).collect();
        out.push_str(&format!("S{number} {marks}\n"));
    }
    out.push_str("🟩 8.5+ 🟨 7.5+ 🟧 6+ 🟥 below 6 ⬛ no rating");
    out
}

// ---- The watchlist ----

async fn watchlist(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    Ok(shared::list(&sdk::read_store(ctx, WATCHLIST).await?["items"]).to_vec())
}

async fn change_watchlist(ctx: &ExtensionContext, title: Value, add: bool) -> CoreResult {
    sdk::update_store(ctx, WATCHLIST, move |store| {
        let mut items = shared::list(&store["items"]).to_vec();
        items.retain(|item| item["id"] != title["id"]);
        if add {
            items.insert(0, title);
        }
        store["items"] = json!(items);
        Ok(())
    })
    .await
}

fn watch_action(view: &mut ui::View, saved: &[Value], title: &Value) -> String {
    let known = saved.iter().any(|item| item["id"] == title["id"]);
    let label = if known { "Remove from Watchlist" } else { "Add to Watchlist" };
    view.action(label, "watch", json!({"title": title, "add": !known}))
}

// ---- Screens ----

fn title_of(item: &Value) -> Option<Value> {
    let (id, title) = (shared::id(&item["imdbID"]), given(&item["Title"]));
    let kind = ui::text(item, "Type");
    (id.starts_with("tt") && !title.is_empty() && matches!(kind, "movie" | "series" | "episode"))
        .then(|| json!({"id": id, "title": title, "year": given(&item["Year"]), "kind": kind, "poster": shared::picture(&item["Poster"])}))
}

/// Rows in the sections "Movies" and "TV Series".
fn sections(view: &mut ui::View, titles: &[Value], saved: &[Value], extra: &[String]) -> Vec<Value> {
    let mut out = vec![];
    for (heading, series) in [("Movies", false), ("TV Series", true)] {
        let mut rows = vec![];
        for title in titles.iter().filter(|title| (title["kind"] == "series") == series) {
            let (id, name) = (ui::text(title, "id"), ui::text(title, "title"));
            let mut actions = vec![view.action("Show Ratings", "push", json!({"screen": "title", "id": id, "title": name})), watch_action(view, saved, title)];
            actions.push(view.action("Open in IMDb", "open", format!("https://www.imdb.com/title/{id}/")));
            actions.push(view.action("Copy Title", "copy", name));
            actions.extend(extra.iter().cloned());
            let mark = if saved.iter().any(|item| item["id"] == id) { "On watchlist" } else { "" };
            rows.push(shared::row(id, name, ui::text(title, "year"), ui::text(title, "poster"), &[mark.to_owned()], &actions));
        }
        if !rows.is_empty() {
            out.push(ui::section(heading, rows));
        }
    }
    out
}

async fn search(ctx: &ExtensionContext, key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let (query, screen) = (shared::query(state), shared::top(state));
    let kind = Some(ui::text(&screen, "kind")).filter(|kind| matches!(*kind, "movie" | "series")).unwrap_or("all");
    let mut view = ui::View::default();
    let options = [("all", "All"), ("movie", "Movies"), ("series", "TV Series")];
    let menu = shared::menu(&mut view, "Show", kind, "set", json!({"$": "kind", "pages": 1}), &options);
    if query.is_empty() {
        return Ok(shared::notice(state, view, "Search movies and TV series", "Type a title to see its ratings", &[], Some(menu)));
    }
    let filter = if kind == "all" { String::new() } else { format!("&type={kind}") };
    let base = format!("s={}{filter}", sdk::encode_component(&query));
    let load = |page: i64, _| {
        let params = format!("{base}&page={page}");
        async move { omdb(key, &params, fresh).await }
    };
    let more = |answer: &Value, page: i64| shared::int(&answer["totalResults"]).is_some_and(|all| all > page * 10);
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search OMDb", &reason, "")),
    };
    let mut titles: Vec<Value> = vec![];
    for title in found.rows("Search").iter().filter_map(title_of) {
        // OMDb repeats entries on later pages.
        if titles.iter().all(|known| known["id"] != title["id"]) {
            titles.push(title);
        }
    }
    let saved = watchlist(ctx).await.unwrap_or_default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = sections(&mut view, &titles, &saved, std::slice::from_ref(&refresh));
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "Nothing found", "Try the full title. Very short words match too much.", &[refresh], Some(menu))
    } else {
        let props = json!({"searchBarPlaceholder": "Movie or TV series", "searchBarAccessory": menu});
        shared::finish(state, view, "RatingsDB", ui::node("List", props, rows))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

async fn saved_titles(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let saved = watchlist(ctx).await?;
    let mut view = ui::View::default();
    let rows = sections(&mut view, &saved, &saved, &[]);
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "Your watchlist is empty", "Add titles with “Add to Watchlist” in Search Ratings", &[], None));
    }
    Ok(shared::finish(state, view, "Watchlist", ui::node("List", json!({"searchBarPlaceholder": "Filter your watchlist"}), rows)))
}

async fn title_screen(ctx: &ExtensionContext, key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let id = shared::id(&shared::top(state)["id"]);
    let page = format!("https://www.imdb.com/title/{id}/");
    let found = match omdb(key, &format!("i={id}&plot=full"), fresh).await {
        Ok(found) if !found.is_null() => found,
        Ok(_) => return Ok(shared::failed(state, "Could not load the title", "OMDb does not know it", &page)),
        Err(reason) => return Ok(shared::failed(state, "Could not load the title", &reason, &page)),
    };
    let (title, year) = (given(&found["Title"]), given(&found["Year"]));
    let series = found["Type"] == "series";
    let seasons = shared::int(&found["totalSeasons"]).unwrap_or(0).clamp(0, MOST_SEASONS);
    let mut text = format!("# {}\n\n{}", ui::escape_markdown(&title), shared::figure(&shared::picture(&found["Poster"])));
    text.push_str(&format!("{}\n\n", ui::escape_markdown(&Some(shared::prose(&found["Plot"], 6000)).filter(|plot| plot != "N/A").unwrap_or_default())));
    let mut facts = vec![];
    for rating in shared::list(&found["Ratings"]).iter().take(6) {
        let name = match ui::text(rating, "Source") {
            "Internet Movie Database" => "IMDb".to_owned(),
            other => shared::clip(other, 40),
        };
        let votes = if name == "IMDb" { given(&found["imdbVotes"]) } else { String::new() };
        let votes = if votes.is_empty() { votes } else { format!(" ({votes} votes)") };
        facts.extend(shared::labels("Detail", &[(&name, format!("{}{votes}", shared::show(&rating["Value"])))]));
    }
    if facts.is_empty() {
        facts.extend(shared::labels("Detail", &[("Ratings", "None yet".into())]));
    }
    facts.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
    let fields = [
        ("Year", "Year"), ("Released", "Released"), ("Runtime", "Runtime"), ("Rated", "Rated"), ("Seasons", "totalSeasons"), ("Director", "Director"),
        ("Writer", "Writer"), ("Cast", "Actors"), ("Language", "Language"), ("Country", "Country"), ("Awards", "Awards"), ("Box Office", "BoxOffice"),
    ];
    let shown: Vec<(&str, String)> = fields.iter().map(|(label, field)| (*label, given(&found[*field]))).collect();
    facts.extend(shared::labels("Detail", &shown));
    let genres: Vec<String> = given(&found["Genre"]).split(", ").filter(|genre| !genre.is_empty()).map(str::to_owned).collect();
    facts.extend(shared::tags("Detail", "Genres", &genres));
    let mut view = ui::View::default();
    let next = |screen: &str| json!({"screen": screen, "id": id, "title": title, "year": year, "seasons": seasons});
    let mut actions = vec![view.action("Where to Watch", "push", next("streaming"))];
    if series && seasons > 0 {
        let mut episodes = next("episodes");
        (episodes["q"], episodes["filter"], episodes["season"]) = (json!(""), json!("none"), json!("1"));
        actions.push(view.action("Show Episodes", "push", episodes));
        actions.push(view.action("Show Ratings Graph", "push", next("graph")));
    }
    if let Some(entry) = title_of(&found) {
        actions.push(watch_action(&mut view, &watchlist(ctx).await.unwrap_or_default(), &entry));
    }
    actions.push(view.action("AI Overview", "push", next("ai")));
    for (name, link) in sites(&id, &title, &year, series) {
        actions.push(view.action(&format!("Open {name}"), "open", link));
    }
    actions.push(view.action("Copy Title", "copy", title.as_str()));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    Ok(shared::finish(state, view, &title, shared::detail(&text, facts, &actions)))
}

async fn streaming_screen(payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (id, title) = (shared::id(&screen["id"]), shared::show(&screen["title"]));
    let Some(key) = shared::key(payload, "watchModeApiKey") else {
        let text = "Streaming offers need a free WatchMode key. Paste it in the extension settings.";
        return Ok(shared::needs_key(state, "Add your WatchMode key", text, "https://api.watchmode.com/requestApiKey/"));
    };
    let region = Some(shared::preference(payload, "region")).filter(|r| r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase())).unwrap_or_else(|| "US".into());
    let found = match streaming(&key, &id, &region, fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the offers", &reason, "")),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut groups = vec![];
    for kind in ["Subscription", "Free", "TV provider", "Rent", "Buy"] {
        let mut rows = vec![];
        for (index, offer) in shared::list(&found).iter().filter(|offer| offer["kind"] == kind).enumerate() {
            let mut actions = vec![];
            if let Some(link) = offer["link"].as_str() {
                actions.push(view.action("Open in Browser", "open", link));
                actions.push(view.action("Copy Link", "copy", link));
            }
            actions.push(refresh.clone());
            let seasons = shared::int(&offer["seasons"]).filter(|n| *n > 0).map(|n| shared::count(n, "season")).unwrap_or_default();
            let notes = [seasons, ui::text(offer, "format").to_owned(), ui::text(offer, "price").to_owned()];
            rows.push(shared::row(&format!("{kind}-{index}"), ui::text(offer, "name"), "", "📺", &notes, &actions));
        }
        if !rows.is_empty() {
            groups.push(ui::section(kind, rows));
        }
    }
    if groups.is_empty() {
        let text = format!("WatchMode knows no offers in the region {region}. Another region can be chosen in the settings.");
        return Ok(shared::notice(state, view, "Not available to stream", &text, &[refresh], None));
    }
    Ok(shared::finish(state, view, &format!("Where to Watch {title}"), ui::node("List", json!({}), groups)))
}

async fn episodes_screen(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let (screen, query) = (shared::top(state), shared::query(state));
    let (id, title) = (shared::id(&screen["id"]), shared::show(&screen["title"]));
    let last = shared::int(&screen["seasons"]).unwrap_or(1).clamp(1, MOST_SEASONS);
    let number = shared::int(&screen["season"]).unwrap_or(1).clamp(1, last);
    let mut view = ui::View::default();
    let names: Vec<(String, String)> = (1..=last).map(|n| (n.to_string(), format!("Season {n}"))).collect();
    let options: Vec<(&str, &str)> = names.iter().map(|(value, name)| (value.as_str(), name.as_str())).collect();
    let menu = shared::menu(&mut view, "Season", &number.to_string(), "set", json!({"$": "season"}), &options);
    let found = match omdb(key, &format!("i={id}&Season={number}"), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the episodes", &reason, "")),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, episode) in shared::list(&found["Episodes"]).iter().take(500).enumerate() {
        let (name, link) = (given(&episode["Title"]), shared::id(&episode["imdbID"]));
        let label = format!("{}. {}", shared::show(&episode["Episode"]), if name.is_empty() { "Untitled" } else { &name });
        if !shared::matches(&query, &[&label]) {
            continue;
        }
        let mut actions = vec![];
        if link.starts_with("tt") {
            actions.push(view.action("Show Ratings", "push", json!({"screen": "title", "id": link, "title": name})));
            actions.push(view.action("Open in IMDb", "open", format!("https://www.imdb.com/title/{link}/")));
        }
        actions.extend([view.action("Copy Title", "copy", name.as_str()), refresh.clone()]);
        let rating = shared::num(&episode["imdbRating"]).map(|n| format!("{} {n:.1}", mark(n))).unwrap_or_default();
        rows.push(shared::row(&format!("episode-{index}"), &label, "", "", &[shared::day(&given(&episode["Released"])), rating], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No episodes found", "OMDb has none for this season or search", &[refresh], Some(menu)));
    }
    let props = json!({"searchBarPlaceholder": "Filter episodes", "searchBarAccessory": menu});
    Ok(shared::finish(state, view, &format!("{title}: Season {number}"), ui::node("List", props, rows)))
}

async fn graph_screen(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (id, title) = (shared::id(&screen["id"]), shared::show(&screen["title"]));
    let last = shared::int(&screen["seasons"]).unwrap_or(1).clamp(1, MOST_SEASONS);
    let (mut seasons, mut missing) = (Seasons::new(), vec![]);
    let numbers: Vec<i64> = (1..=last).collect();
    for group in numbers.chunks(5) {
        let mut running = tokio::task::JoinSet::new();
        for number in group {
            let (key, params, number) = (key.to_owned(), format!("i={id}&Season={number}"), *number);
            running.spawn(async move { (number, omdb(&key, &params, fresh).await) });
        }
        while let Some(done) = running.join_next().await {
            match done {
                Ok((number, Ok(answer))) => seasons.push(season(&answer, number)),
                Ok((_, Err(reason))) => missing.push(reason),
                Err(_) => missing.push("A season could not be loaded".into()),
            }
        }
        // With a rejected key or a used up limit the other seasons would fail as well.
        if seasons.is_empty() {
            break;
        }
    }
    if let (true, Some(reason)) = (seasons.is_empty(), missing.first()) {
        return Ok(shared::failed(state, "Could not load the ratings", reason, ""));
    }
    seasons.sort_by_key(|(number, _)| *number);
    let table = graph(&seasons);
    let mut text = format!("# {}\n\n", ui::escape_markdown(&title));
    if table.is_empty() {
        text.push_str("There are no episode ratings yet.");
    } else {
        text.push_str(&format!("🟩 8.5+ · 🟨 7.5+ · 🟧 6+ · 🟥 below 6 · ⬛ no rating\n\n{table}"));
    }
    if !missing.is_empty() {
        text.push_str(&format!("{} could not be loaded. Press Refresh to try again.", shared::count(missing.len() as i64, "season")));
    }
    let mut view = ui::View::default();
    let actions = [view.action("Copy Shareable Ratings", "copy", shareable(&title, &seasons)), view.action("Refresh", "refresh", Value::Null)];
    Ok(shared::finish(state, view, &format!("{title}: Ratings"), shared::detail(&text, vec![], &actions)))
}

async fn ai_screen(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (title, year) = (shared::show(&screen["title"]), shared::show(&screen["year"]));
    let prompt = format!("Give a short, spoiler-free overview of “{title}” ({year}): what it is about, its tone, how critics and viewers received it, and who may like it. Answer in Markdown with short paragraphs.");
    let load = async {
        let reply = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {}})).await?;
        let text = reply.as_str().or(reply["text"].as_str()).unwrap_or_default().trim().to_owned();
        if text.is_empty() { Err("The AI gave no answer".into()) } else { Ok(json!(text)) }
    };
    let answer = match shared::cached(&format!("ai {title} {year}"), fresh, load).await {
        Ok(answer) => answer,
        Err(reason) => return Ok(shared::failed(state, "Could not get an AI overview", &reason, "")),
    };
    let mut view = ui::View::default();
    let answer = shared::prose(&answer, 20_000);
    let actions = [view.action("Copy Overview", "copy", answer.as_str()), view.action("Ask Again", "refresh", Value::Null)];
    let text = format!("# {}\n\n{answer}", ui::escape_markdown(&title));
    Ok(shared::finish(state, view, &format!("{title}: AI Overview"), shared::detail(&text, vec![], &actions)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "view-watchlist" {
        json!({"screen": "watchlist"})
    } else {
        json!({"screen": "search", "q": ui::clean_line(ui::text(&payload["argumentValues"], "search"), 200)})
    };
    let mut fresh = false;
    let mut said = None;
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(_, data) => {
            let add = data["add"] == true;
            change_watchlist(ctx, data["title"].clone(), add).await?;
            said = Some(if add { "Added to your watchlist" } else { "Removed from your watchlist" });
        }
        Step::Done(reply) => return Ok(reply),
    }
    let screen = shared::top(state);
    let screen = ui::text(&screen, "screen");
    let key = shared::key(payload, "omdbToken");
    let reply = match (screen, key) {
        ("watchlist", _) => saved_titles(ctx, state).await?,
        ("streaming", _) => streaming_screen(payload, state, fresh).await?,
        ("ai", _) => ai_screen(ctx, state, fresh).await?,
        (_, None) => shared::needs_key(state, "Add your OMDb key", "Ratings come from OMDb. Get a free key and paste it in the extension settings.", KEY_PAGE),
        ("title", Some(key)) => title_screen(ctx, &key, state, fresh).await?,
        ("episodes", Some(key)) => episodes_screen(&key, state, fresh).await?,
        ("graph", Some(key)) => graph_screen(&key, state, fresh).await?,
        (_, Some(key)) => search(ctx, &key, state, fresh).await?,
    };
    Ok(match said {
        Some(text) => shared::say(reply, text),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omdb_failures_are_told_apart() {
        let read = |status, body: Value| read_omdb(status, Ok(body));
        assert!(read(401, json!({"Response": "False", "Error": "Invalid API key!"})).unwrap_err().contains("settings"));
        assert!(read(401, json!({"Response": "False", "Error": "Request limit reached!"})).unwrap_err().contains("daily limit"));
        assert_eq!(read(200, json!({"Response": "False", "Error": "Movie not found!"})), Ok(None));
        assert_eq!(read(200, json!({"Response": "False", "Error": "Too many results."})), Ok(None));
        assert!(read(200, json!({"Response": "True"})).unwrap().is_some());
        assert!(read(200, json!([])).is_err() && read_omdb(200, Err("bad".into())).is_err());
        assert!(read(200, json!({"Response": "False", "Error": "Ошибка"})).unwrap_err().contains("ошибка"));
    }

    #[test]
    fn addresses_are_made_from_titles() {
        assert_eq!(slug("The Office (US)", '_'), "the_office_us");
        assert_eq!(slug("Schindler's List", '-'), "schindlers-list");
        assert_eq!(slug("Брат 🎬", '-'), "");
        let all = sites("tt1", "Брат", "1997", false);
        assert!(all.iter().all(|(name, link)| *name != "Metacritic" && web::safe_link(link).is_some()));
        assert!(sites("tt1", "Dark", "2017", true).iter().any(|(_, link)| link == "https://www.rottentomatoes.com/tv/dark"));
    }

    #[test]
    fn offers_are_listed_once() {
        let source = |name: &str, kind: &str, price: Value| json!({"name": name, "type": kind, "web_url": "https://x.example/", "price": price, "format": "HD"});
        let found = offers(&json!({"sources": [source("Netflix", "sub", Value::Null), source("Netflix", "sub", Value::Null), source("Apple TV", "rent", json!(3.99)),
            source("Apple TV", "buy", json!(9.99)), source("", "sub", Value::Null), source("X", "other", Value::Null), 5]}));
        assert_eq!(found.iter().map(|o| ui::text(o, "kind")).collect::<Vec<_>>(), ["Subscription", "Rent", "Buy"]);
        assert_eq!(found[1]["price"], "3.99");
        assert!(offers(&Value::Null).is_empty());
    }

    #[test]
    fn the_graph_shows_every_episode() {
        let first = season(&json!({"Episodes": [{"Episode": "1", "imdbRating": "9.0"}, {"Episode": "2", "imdbRating": "N/A"}, {"Episode": "x"}, {"Episode": "3", "imdbRating": "5.9"}]}), 1);
        let many = (2, (1..=12).map(|n| (n, Some(7.5))).collect());
        let all: Seasons = vec![first, many, (3, vec![])];
        let text = graph(&all);
        assert!(text.contains("### Season 1 · average 7.5\n\n| E1 | E2 | E3 |\n| --- | --- | --- |\n| 🟩 9.0 | ⬛ – | 🟥 5.9 |"), "{text}");
        assert!(text.contains("| E11 | E12 |") && !text.contains("Season 3"));
        assert!(shareable("Dark", &all).starts_with("Dark\nS1 🟩⬛🟥\nS2 🟨"));
        assert_eq!(graph(&vec![]), "");
    }
}
