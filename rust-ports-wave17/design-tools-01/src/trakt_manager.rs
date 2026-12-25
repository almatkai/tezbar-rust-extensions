//! Trakt Manager: search, watchlist, history, lists and calendar of the user's Trakt account.
mod api;
mod changes;
mod marks;
mod media;
mod screens;
mod signin;

use crate::kit::{self, array, text, After, App, Fault, View};
use api::Page;
use chrono::Local;
use serde_json::{json, Value};
use signin::Access;
use std::collections::BTreeMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Entries asked for at once, and the most that one grid shows.
const PART: &str = "20";
const MOST: usize = 400;
const FULL: (&str, &str) = ("extended", "full,images");

struct Trakt {
    command: String,
}

/// One list of Trakt that a grid shows, alone or merged with another one.
struct Source {
    kind: &'static str,
    path: String,
    query: Vec<(&'static str, String)>,
}

impl Source {
    fn new(kind: &'static str, path: impl Into<String>, query: &[(&'static str, &str)]) -> Self {
        Self { kind, path: path.into(), query: query.iter().map(|(name, value)| (*name, (*value).to_owned())).collect() }
    }

    async fn part(&self, ctx: &ExtensionContext, number: u64) -> Result<Page, Fault> {
        let number = number.to_string();
        let own = self.query.iter().map(|(name, value)| (*name, value.as_str()));
        let query: Vec<_> = own.chain([("page", number.as_str()), ("limit", PART)]).collect();
        let mut page = api::get(ctx, &self.path, &query).await?;
        // This list counts titles that it then leaves out, so a short part is its last one.
        if self.path.ends_with("up_next_nitro") && array(&page.data).len().to_string() != PART {
            page.count = 1;
        }
        Ok(page)
    }
}

/// The lists behind a grid.
fn sources(screen: &Value) -> Vec<Source> {
    let (source, chosen) = (text(screen, "source"), text(screen, "type"));
    let id = |name: &str| screen[name]["id"].as_u64().unwrap_or(0);
    let recent: &[(&'static str, &str)] = &[("sort_by", "added"), ("sort_how", "desc"), FULL];
    let pair = |movies: Source, shows: Source| match chosen {
        "movie" => vec![movies],
        "show" => vec![shows],
        _ => vec![movies, shows],
    };
    match source {
        "search" if text(screen, "query").trim().is_empty() => vec![],
        "search" => vec![Source::new("", format!("/search/{chosen}"), &[("query", text(screen, "query").trim()), ("fields", "title"), FULL])],
        "watchlist" => pair(Source::new("movie", "/sync/watchlist/movies/added", recent), Source::new("show", "/sync/watchlist/shows/added", recent)),
        "history" => pair(Source::new("movie", "/sync/history/movies", &[FULL]), Source::new("episode", "/sync/history/shows", &[FULL])),
        "up-next" => pair(Source::new("movie", "/sync/playback/movies", &[FULL]), Source::new("episode", "/sync/progress/up_next_nitro", &[("intent", "continue")])),
        "recommendations" => {
            let fresh: &[(&'static str, &str)] = &[("ignore_collected", "true"), ("ignore_watchlisted", "true"), FULL];
            pair(Source::new("movie", "/recommendations/movies", fresh), Source::new("show", "/recommendations/shows", fresh))
        }
        "discover" => vec![Source::new(if chosen.starts_with("shows") { "show" } else { "movie" }, format!("/{chosen}"), &[FULL])],
        "related" => {
            let (kind, folder) = if screen["title"]["kind"] == "show" { ("show", "shows") } else { ("movie", "movies") };
            vec![Source::new(kind, format!("/{folder}/{}/related", id("title")), &[FULL])]
        }
        "seasons" => vec![Source::new("season", format!("/shows/{}/seasons", id("show")), &[FULL])],
        "episodes" => vec![Source::new("episode", format!("/shows/{}/seasons/{}/episodes", id("show"), screen["season"].as_u64().unwrap_or(0)), &[FULL])],
        _ => vec![],
    }
}

/// Whether the entries of this grid change when something is marked.
fn depends(screen: &Value) -> bool {
    matches!(text(screen, "source"), "watchlist" | "history" | "up-next" | "recommendations") || matches!(text(screen, "kind"), "lists" | "entries" | "dropped")
}

/// Adds the next entries to a grid.
async fn extend(ctx: &ExtensionContext, screen: &mut Value, number: u64) -> Result<(), Fault> {
    let lists = sources(screen);
    let count = |at: usize| if number == 1 { 1 } else { screen["counts"][at].as_u64().unwrap_or(0) };
    let ask = |at: usize| {
        let list = lists.get(at).filter(|_| number <= count(at));
        async move {
            match list {
                Some(list) => list.part(ctx, number).await.map(Some),
                None => Ok(None),
            }
        }
    };
    let (first, second) = tokio::join!(ask(0), ask(1));
    let (mut found, mut ends, mut counts) = (array(&screen["held"]).to_vec(), vec![], vec![]);
    for (at, page) in [first?, second?].into_iter().enumerate().take(lists.len()) {
        counts.push(json!(page.as_ref().map_or(count(at), |page| page.count)));
        let Some(page) = page else { continue };
        let Some(entries) = page.data.as_array() else {
            return Err(Fault::titled("Unreadable Answer", "Trakt sent something unexpected. Try again later."));
        };
        let mut items: Vec<Value> = entries.iter().filter_map(|entry| media::item(lists[at].kind, entry)).collect();
        for item in items.iter_mut().filter(|item| screen["show"].is_object() && !item["show"].is_object()) {
            item["show"] = screen["show"].clone();
        }
        if number < page.count {
            ends.extend(items.last().map(|item| text(item, "at").to_owned()));
        }
        found.extend(items);
    }
    let (shown, held) = if lists.len() > 1 { media::merge(found, &ends) } else { (found, vec![]) };
    let mut all = if number == 1 { vec![] } else { array(&screen["items"]).to_vec() };
    all.extend(shown);
    let more = all.len() < MOST && counts.iter().any(|count| count.as_u64() > Some(number));
    all.truncate(MOST);
    (screen["items"], screen["held"], screen["counts"]) = (json!(all), json!(held), json!(counts));
    (screen["page"], screen["more"]) = (json!(number), json!(more));
    Ok(())
}

/// The personal lists, as far as they are not deleted.
async fn lists(ctx: &ExtensionContext) -> Result<Value, Fault> {
    let found = api::all(ctx, "/users/me/lists", &[], 10).await?;
    let lists = found.iter().filter_map(|list| {
        let id = media::id(list)?;
        (!marks::gone("lists", &id.to_string())).then(|| {
            json!({"id": id, "name": list["name"], "description": list["description"], "privacy": list["privacy"], "count": list["item_count"].as_u64().unwrap_or(0)})
        })
    });
    Ok(lists.collect())
}

/// The entries of a personal list.
async fn entries(ctx: &ExtensionContext, screen: &mut Value, number: u64) -> Result<(), Fault> {
    let path = format!("/users/me/lists/{}/items/movie,show,season,episode", screen["list"]["id"].as_u64().unwrap_or(0));
    let page = api::get(ctx, &path, &[FULL, ("page", &number.to_string()), ("limit", "100")]).await?;
    let mut items = if number == 1 { vec![] } else { array(&screen["items"]).to_vec() };
    items.extend(array(&page.data).iter().filter_map(|entry| media::item("", entry)));
    screen["more"] = json!(page.count > number && items.len() < MOST);
    items.truncate(MOST);
    (screen["items"], screen["page"]) = (json!(items), json!(number));
    Ok(())
}

async fn calendar(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let window = media::window(text(screen, "type"), Local::now().date_naive());
    let ask = |kind: &str| {
        let path = format!("/calendars/my/{kind}/{}/{}", window.start, window.days);
        async move { api::get(ctx, &path, &[]).await }
    };
    let (shows, movies) = tokio::join!(ask("shows"), ask("movies"));
    let missing = match (&shows, &movies) {
        (Err(_), Err(fault)) => return Err(fault.clone()),
        (Err(fault), _) => Some(format!("The episodes are missing. {}", fault.message)),
        (_, Err(fault)) => Some(format!("The movies are missing. {}", fault.message)),
        _ => None,
    };
    let mut days: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut add = |date: chrono::NaiveDate, order: String, entry: Value| {
        if (window.first..=window.last).contains(&date) {
            days.entry(date.format("%Y-%m-%d").to_string()).or_default().push(json!({"order": order, "item": entry}));
        }
    };
    for entry in shows.iter().flat_map(|page| array(&page.data)) {
        if let (Some(at), Some(item)) = (media::local(text(entry, "first_aired")), media::item("episode", entry)) {
            add(at.date_naive(), at.format("%H:%M").to_string(), item);
        }
    }
    for entry in movies.iter().flat_map(|page| array(&page.data)) {
        let released = chrono::NaiveDate::parse_from_str(text(entry, "released"), "%Y-%m-%d");
        if let (Ok(date), Some(item)) = (released, media::item("movie", entry)) {
            // After the episodes of that day.
            add(date, "~".into(), item);
        }
    }
    let mut left = MOST;
    let days = days.into_iter().map(|(date, mut entries)| {
        entries.sort_by(|a, b| text(a, "order").cmp(text(b, "order")));
        entries.truncate(left);
        left -= entries.len();
        json!({"date": date, "entries": entries})
    });
    (screen["days"], screen["missing"]) = (days.collect(), json!(missing));
    Ok(())
}

async fn people(ctx: &ExtensionContext, screen: &mut Value, number: u64) -> Result<(), Fault> {
    let query = text(screen, "query").trim().to_owned();
    if query.is_empty() {
        (screen["people"], screen["more"]) = (json!([]), json!(false));
        return Ok(());
    }
    let page = api::get(ctx, "/search/person", &[("query", &query), ("extended", "full"), ("page", &number.to_string()), ("limit", PART)]).await?;
    let mut people = if number == 1 { vec![] } else { array(&screen["people"]).to_vec() };
    people.extend(array(&page.data).iter().filter_map(|entry| {
        let person = &entry["person"];
        Some(json!({"id": media::id(person)?, "name": person["name"], "known": person["known_for_department"], "slug": person["ids"]["slug"]}))
    }));
    screen["more"] = json!(page.count > number && people.len() < MOST);
    (screen["people"], screen["page"]) = (json!(people), json!(number));
    Ok(())
}

impl Trakt {
    /// Puts the sign-in in the place of the screen while nobody is signed in.
    async fn gate(&self, ctx: &ExtensionContext, screen: &mut Value) -> bool {
        let access = match signin::access(ctx).await {
            Ok(Access::Ready) => Value::Null,
            Ok(Access::Setup) => json!({"state": "setup"}),
            Ok(Access::Nobody) => json!({"state": "nobody"}),
            Ok(Access::Waiting { code, url }) => json!({"state": "waiting", "code": code, "url": url}),
            // A new sign-in replaces what cannot be read.
            Err(reason) => json!({"state": "setup", "reason": reason}),
        };
        screen["access"] = access;
        screen["access"].is_null()
    }

    async fn fetch(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "titles" if screen["source"] == "credits" => {
                let kind = if screen["type"] == "show" { "show" } else { "movie" };
                let path = format!("/people/{}/{}", screen["person"]["id"].as_u64().unwrap_or(0), api::plural(kind));
                let mut items = media::credits(&api::get(ctx, &path, &[FULL]).await?.data, kind);
                items.truncate(MOST);
                screen["items"] = json!(items);
            }
            "titles" => {
                (screen["held"], screen["counts"]) = (json!([]), json!([]));
                extend(ctx, screen, 1).await?;
            }
            "lists" | "pick" => screen["lists"] = lists(ctx).await?,
            "entries" => entries(ctx, screen, 1).await?,
            "dropped" => {
                let found = api::all(ctx, "/users/hidden/dropped", &[("type", "show"), FULL], 10).await?;
                let items = found.iter().filter_map(|entry| {
                    let mut item = media::item("show", entry)?;
                    item["hidden"] = json!(media::moment(text(entry, "hidden_at")));
                    Some(item)
                });
                screen["items"] = items.take(MOST).collect();
            }
            "calendar" => calendar(ctx, screen).await?,
            "people" => people(ctx, screen, 1).await?,
            _ => {}
        }
        Ok(())
    }
}

impl App for Trakt {
    fn home(&self, _: &Value) -> Value {
        let grid = |source: &str, chosen: &str| json!({"kind": "titles", "source": source, "type": chosen, "grid": true, "root": true});
        let search = |chosen: &str| json!({"kind": "titles", "source": "search", "type": chosen, "grid": true, "server": true, "query": "", "root": true});
        match self.command.as_str() {
            "movies" => search("movie"),
            "shows" => search("show"),
            "episodes" => search("episode"),
            "watchlist" => grid("watchlist", "all"),
            "up-next" => grid("up-next", "all"),
            "history" => grid("history", "all"),
            "discover" => grid("discover", "movies/trending"),
            "recommendations" => grid("recommendations", "movie"),
            "lists" => json!({"kind": "lists", "root": true}),
            "dropped-shows" => json!({"kind": "dropped", "root": true}),
            "calendar" => json!({"kind": "calendar", "type": "week", "root": true}),
            "search-people" => json!({"kind": "people", "server": true, "query": "", "root": true}),
            _ => search("movie,show"),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !self.gate(ctx, screen).await {
            return Ok(());
        }
        let titles = matches!(text(screen, "kind"), "titles" | "detail");
        if titles {
            marks::refresh(ctx);
        }
        screen["edits"] = json!(marks::edits());
        let result = self.fetch(ctx, screen).await;
        // The sign-in may have ended on the way.
        if result.is_err() && !self.gate(ctx, screen).await {
            return Ok(());
        }
        if titles && result.is_ok() {
            marks::settle().await;
            screen["marks"] = json!(marks::version());
        }
        result
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["more"] != true || screen["access"].is_object() {
            return Ok(());
        }
        let next = screen["page"].as_u64().unwrap_or(1) + 1;
        match text(screen, "kind") {
            "titles" => extend(ctx, screen, next).await,
            "entries" => entries(ctx, screen, next).await,
            "people" => people(ctx, screen, next).await,
            _ => Ok(()),
        }
    }

    async fn tick(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        if screen["access"]["state"] == "waiting" {
            return self.ask(ctx, screen, After::Stay).await;
        }
        let shows = screen["access"].is_null() && screen["fault"].is_null() && matches!(text(screen, "kind"), "titles" | "detail");
        let version = json!(marks::version());
        if shows && screen["marks"] != version {
            screen["marks"] = version;
            return Ok(After::Redraw);
        }
        Ok(After::Stay)
    }

    fn stale(&self, screen: &Value) -> bool {
        screen["access"].is_object() || (depends(screen) && screen["edits"] != marks::edits())
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        screens::frame(screen, view)
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        screens::draw(screen, view)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "type" => screen["type"] = json!(text(&payload["formValues"], "value")),
            "client" => {
                let client = text(&kit::typed(payload, screen), "client").trim().to_owned();
                if !signin::is_client(&client) {
                    return kit::wrong(screen, vec![("client", "This is not a client ID. Copy it from your app on Trakt.".into())]).map(|()| After::Redraw);
                }
                signin::begin(ctx, Some(client)).await?;
                screen["values"] = Value::Null;
            }
            "sign-in" => signin::begin(ctx, None).await?,
            "check" => return self.ask(ctx, screen, After::Said("Not Yet".into(), "Trakt still waits for the code.".into())).await,
            "cancel" => signin::cancel(ctx).await?,
            "forget" => signin::leave(ctx).await?,
            "sign-out" => {
                let message = "Tezbar forgets the sign-in and the client ID. Your data on Trakt stays as it is.";
                if !kit::confirm(ctx, "Sign out of Trakt?", message, "Sign Out").await? {
                    return Ok(After::Redraw);
                }
                signin::leave(ctx).await?;
                marks::clear();
            }
            _ => return changes::act(ctx, verb, &data, payload, screen).await,
        }
        Ok(After::Reload)
    }
}

impl Trakt {
    /// Asks Trakt whether the code was typed; `not_yet` is the answer if it was not.
    async fn ask(&self, ctx: &ExtensionContext, screen: &mut Value, not_yet: After) -> Result<After, Fault> {
        match signin::poll(ctx).await {
            Ok(true) => {
                marks::clear();
                Ok(After::Changed("Signed In to Trakt".into(), String::new()))
            }
            Ok(false) => Ok(not_yet),
            Err(fault) => {
                self.gate(ctx, screen).await;
                Err(fault)
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Trakt { command: command.to_owned() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_know_their_lists() {
        let paths = |screen: Value| sources(&screen).into_iter().map(|source| source.path).collect::<Vec<_>>();
        assert!(paths(json!({"source": "search", "type": "movie", "query": "  "})).is_empty());
        assert_eq!(paths(json!({"source": "search", "type": "movie,show", "query": "a/b"})), ["/search/movie,show"]);
        assert_eq!(paths(json!({"source": "history", "type": "all"})), ["/sync/history/movies", "/sync/history/shows"]);
        assert_eq!(paths(json!({"source": "history", "type": "show"})), ["/sync/history/shows"]);
        assert_eq!(paths(json!({"source": "discover", "type": "shows/popular"})), ["/shows/popular"]);
        assert_eq!(paths(json!({"source": "related", "title": {"kind": "show", "id": 7}})), ["/shows/7/related"]);
        assert_eq!(paths(json!({"source": "episodes", "show": {"id": 7}, "season": 2})), ["/shows/7/seasons/2/episodes"]);
    }
}
