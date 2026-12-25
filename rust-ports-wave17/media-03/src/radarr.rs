//! The user's own Radarr servers: finding and adding films, the library, what is coming, missing
//! or unmonitored, the download queue and the state of the servers.
use crate::kit::{self, array, show, text, After, App, Fault, View};
use chrono::{DateTime, NaiveDate, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::cmp::Reverse;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};

const STORE: &str = "add-movie";
/// Films shown at first and added by "Load more".
const STEP: usize = 100;
/// A large library is a long answer.
const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Server {
    name: String,
    url: String,
    key: String,
}

struct Radarr {
    command: &'static str,
    servers: Result<Vec<Server>, Fault>,
    active: usize,
    argument: String,
}

fn server(payload: &Value, which: &str) -> Option<Server> {
    let value = |name: &str| kit::preference(payload, &format!("{which}Instance{name}"));
    let url = value("Url").trim_end_matches('/').to_owned();
    let valid = url::Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && url.query().is_none() && url.password().is_none());
    let name = value("Name");
    (valid && !name.is_empty()).then_some(())?;
    Some(Server { name, url, key: kit::key_from(payload, &format!("{which}InstanceApiKey"))? })
}

fn servers(payload: &Value) -> Result<Vec<Server>, Fault> {
    let first = server(payload, "primary").ok_or_else(|| {
        Fault::setup("Set Up Your Radarr Server", "Enter a name, the full address (for example http://localhost:7878) and the API key of your Radarr server in the extension settings. Radarr shows the key under Settings, General.")
    })?;
    let second = (payload["preferences"]["enableSecondaryInstance"] == true).then(|| server(payload, "secondary")).flatten();
    Ok(std::iter::once(first).chain(second).collect())
}

fn moment(value: &Value) -> Option<DateTime<Utc>> {
    let raw = value.as_str()?.trim();
    DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Utc)).ok().or_else(|| Some(NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0)?.and_utc()))
}

/// The next release of a film: digital, cinemas or disc, whichever of these comes first in this
/// order and is still ahead; otherwise the first known date.
fn next_release(film: &Value, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let dates: Vec<DateTime<Utc>> = ["digital", "cinemas", "disc"].iter().filter_map(|name| moment(&film[*name])).collect();
    dates.iter().find(|date| **date > now).or(dates.first()).copied()
}

fn first_release(film: &Value) -> Option<DateTime<Utc>> {
    ["cinemas", "digital", "disc"].iter().find_map(|name| moment(&film[*name]))
}

/// "missing", "upcoming" or "not-released"
fn availability(film: &Value, now: DateTime<Utc>) -> &'static str {
    match first_release(film) {
        None => "not-released",
        Some(date) if date > now => "upcoming",
        Some(_) => "missing",
    }
}

fn poster(film: &Value) -> String {
    let image = array(&film["images"]).iter().find(|image| image["coverType"] == "poster").unwrap_or(&Value::Null);
    let remote = kit::picture(&image["remoteUrl"]);
    if remote.is_empty() { kit::picture(&image["url"]) } else { remote }
}

fn year(film: &Value) -> String {
    film["year"].as_i64().filter(|year| *year > 0).map(|year| year.to_string()).unwrap_or_default()
}

fn titled(film: &Value) -> String {
    let (title, year) = (show(&film["title"]), year(film));
    if year.is_empty() { title } else { format!("{title} ({year})") }
}

/// What the grids need of one film.
fn slim(film: &Value) -> Value {
    let sort = show(&film["sortTitle"]);
    json!({
        "id": film["id"].as_i64(), "title": show(&film["title"]), "sort": if sort.is_empty() { show(&film["title"]).to_lowercase() } else { sort },
        "year": film["year"].as_i64(), "tmdb": film["tmdbId"].as_i64().filter(|id| *id > 0), "imdb": show(&film["imdbId"]), "poster": poster(film),
        "file": film["hasFile"] == true, "path": film["movieFile"]["path"].as_str(), "watched": film["monitored"] == true,
        "cinemas": film["inCinemas"].as_str(), "digital": film["digitalRelease"].as_str(), "disc": film["physicalRelease"].as_str(),
    })
}

fn ratings(film: &Value) -> String {
    let of = |name: &str| kit::number(&film["ratings"][name]["value"]).filter(|n| *n > 0.0);
    let parts = [of("imdb").map(|n| format!("IMDb: {n:.1}/10")), of("tmdb").map(|n| format!("TMDB: {n:.1}/10")), of("rottenTomatoes").map(|n| format!("RT: {n:.0}%"))];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" • ")
}

/// A list of facts in Markdown; empty ones are left out.
fn facts(rows: &[(&str, String)]) -> String {
    rows.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("- **{name}:** {}\n", ui::escape_markdown(value))).collect()
}

/// How far a download is: a text and per cent.
fn progress(item: &Value) -> (String, String) {
    let (size, left) = (kit::number(&item["size"]).unwrap_or(0.0), kit::number(&item["sizeleft"]).unwrap_or(0.0));
    if size <= 0.0 {
        return ("Unknown size".into(), "0%".into());
    }
    let done = (size - left).clamp(0.0, size);
    let share = format!("{:.0}%", done / size * 100.0);
    (format!("{} / {} ({share})", kit::bytes(&json!(done)), kit::bytes(&json!(size))), share)
}

fn time_left(item: &Value, now: DateTime<Utc>) -> String {
    let given = show(&item["timeleft"]);
    if !given.is_empty() && given != "00:00:00" {
        return given;
    }
    let minutes = moment(&item["estimatedCompletionTime"]).map(|end| end.signed_duration_since(now).num_minutes()).filter(|minutes| *minutes > 0);
    minutes.map(|minutes| format!("{}h {}m", minutes / 60, minutes % 60)).unwrap_or_default()
}

/// Why Radarr refused: it answers with one problem or a list of them.
fn reason(reply: &Reply) -> String {
    let answer = reply.json().unwrap_or_default();
    let first = if answer.is_array() { &answer[0] } else { &answer };
    let said = [text(first, "errorMessage"), text(first, "message")].into_iter().find(|said| !said.is_empty()).unwrap_or_default();
    ui::clean_line(said, 300)
}

impl Radarr {
    fn new(command: &str, payload: &Value) -> Self {
        let command = ["search-movies", "upcoming-releases", "download-queue", "movie-library", "missing-movies", "unmonitored-movies", "instance-status"].into_iter().find(|known| *known == command).unwrap_or("instance-status");
        let servers = servers(payload);
        let second = payload["preferences"]["activeInstance"] == "secondary" && servers.as_ref().is_ok_and(|all| all.len() > 1);
        Self { command, servers, active: usize::from(second), argument: ui::clean_line(text(&payload["argumentValues"], "query"), 300) }
    }

    fn all(&self) -> &[Server] {
        self.servers.as_deref().unwrap_or_default()
    }

    fn server(&self, screen: &Value) -> Result<&Server, Fault> {
        let all = self.servers.as_ref().map_err(Clone::clone)?;
        let chosen = screen["server"].as_u64().and_then(|index| usize::try_from(index).ok()).unwrap_or(self.active);
        all.get(chosen).or(all.first()).ok_or_else(|| "Set up your Radarr server in the extension settings.".into())
    }

    fn name(&self, screen: &Value) -> String {
        self.server(screen).map(|server| server.name.clone()).unwrap_or_else(|_| "Radarr".into())
    }

    async fn fetch(&self, server: &Server, path: &str) -> Result<Value, Fault> {
        let request = || Request::get(format!("{}/api/v3{path}", server.url)).allow_http().header("X-Api-Key", server.key.clone()).timeout(40).limit(LIMIT);
        let reply = kit::read(request).await.map_err(|error| Fault { setup: true, ..Fault::titled("Radarr Not Reached", format!("{error} Check that {} runs and its address in the extension settings.", server.name)) })?;
        if (300..400).contains(&reply.status) {
            return Err(Fault::setup("Wrong Address", format!("{} sent the request to another address. Check its address in the extension settings; it may need https or a path.", server.name)));
        }
        kit::judge(reply, &server.name)
    }

    async fn films(&self, screen: &Value, path: &str) -> Result<Vec<Value>, Fault> {
        let answer = self.fetch(self.server(screen)?, path).await?;
        let films = if answer.is_array() { &answer } else { &answer["records"] };
        let films = films.as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Radarr sent an answer that could not be read."))?;
        Ok(films.iter().filter(|film| film.is_object()).map(slim).collect())
    }

    /// Fetches the films of a grid and brings them into its order.
    async fn grid(&self, screen: &mut Value) -> Result<(), Fault> {
        let now = Utc::now();
        let by_title = |film: &Value| text(film, "sort").to_lowercase();
        let films = match self.command {
            "upcoming-releases" => {
                let end = now.checked_add_days(chrono::Days::new(60)).unwrap_or(now);
                let path = format!("/calendar?start={}&end={}&unmonitored=true", now.format("%Y-%m-%d"), end.format("%Y-%m-%d"));
                let mut films = self.films(screen, &path).await?;
                films.retain(|film| film["file"] != true);
                films.sort_by_cached_key(|film| (next_release(film, now).is_none(), next_release(film, now), by_title(film)));
                films
            }
            "missing-movies" => {
                let mut films = self.films(screen, "/wanted/missing?page=1&pageSize=2000&monitored=true").await?;
                films.sort_by_cached_key(|film| (first_release(film).is_none(), Reverse(first_release(film)), by_title(film)));
                films
            }
            command => {
                let mut films = self.films(screen, "/movie").await?;
                if command == "unmonitored-movies" {
                    films.retain(|film| film["watched"] != true);
                }
                films.sort_by_cached_key(by_title);
                films
            }
        };
        kit::shelve(screen, films);
        screen["shown"] = json!(STEP);
        Ok(())
    }

    /// The choices of the menu above a grid.
    fn filters(&self) -> [(&'static str, &'static str); 4] {
        match self.command {
            "upcoming-releases" => [("all", "All Movies"), ("monitored", "Monitored"), ("unmonitored", "Unmonitored"), ("", "")],
            "missing-movies" => [("all", "All Movies"), ("missing", "🔴 Missing"), ("upcoming", "🟡 Upcoming"), ("not-released", "⚪ Not Released")],
            "unmonitored-movies" => [("all", "All Movies"), ("available", "🟢 Available"), ("missing", "🟡 Missing"), ("", "")],
            _ => [("all", "All Movies"), ("available", "🟢 Available"), ("missing", "🔴 Missing"), ("", "")],
        }
    }

    fn passes(&self, film: &Value, filter: &str, now: DateTime<Utc>) -> bool {
        match (self.command, filter) {
            (_, "all") => true,
            ("missing-movies", _) => availability(film, now) == filter,
            (_, "monitored") => film["watched"] == true,
            (_, "unmonitored") => film["watched"] != true,
            (_, "available") => film["file"] == true,
            _ => film["file"] != true,
        }
    }

    fn note(&self, film: &Value, now: DateTime<Utc>) -> String {
        let state = match self.command {
            "upcoming-releases" => next_release(film, now).map_or("TBA".into(), |date| date.format("%B %-d, %Y").to_string()),
            "missing-movies" => {
                let state = availability(film, now);
                self.filters().iter().find(|(value, _)| *value == state).map(|(_, title)| (*title).to_owned()).unwrap_or_default()
            }
            _ if film["file"] == true => "🟢 Available".into(),
            "unmonitored-movies" => "🟡 Missing".into(),
            _ => "🔴 Missing".into(),
        };
        [year(film), state].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" • ")
    }

    /// Refresh, the other server and the settings: the same on every row.
    fn general(&self, screen: &Value, view: &mut View) -> Vec<String> {
        let mut actions = vec![kit::refresh(view)];
        if self.all().len() > 1 {
            let current = self.name(screen);
            for (index, server) in self.all().iter().enumerate().filter(|(_, server)| server.name != current) {
                actions.push(view.action(&format!("Switch to {}", server.name), "switch", json!(index)));
            }
        }
        actions.push(view.action("Open Settings", "settings", Value::Null));
        actions
    }

    /// The page of a film in Radarr, IMDb and TMDB.
    fn pages(&self, screen: &Value, tmdb: Option<i64>, imdb: &str, view: &mut View) -> Vec<String> {
        let mut actions = vec![];
        if let (Some(id), Ok(server)) = (tmdb, self.server(screen)) {
            actions.push(view.action("Open in Radarr", "open", format!("{}/movie/{id}", server.url)));
        }
        actions.extend(outside(tmdb, imdb, view));
        actions
    }

    fn draw_grid(&self, screen: &Value, view: &mut View) -> Value {
        let films = kit::shelved(screen);
        let now = Utc::now();
        let (filter, query) = (self.filter(screen), text(screen, "query"));
        let shown = screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(STEP);
        let general = self.general(screen, view);
        let fitting: Vec<&Value> = films.iter().filter(|film| self.passes(film, filter, now) && kit::matches(query, &[text(film, "title"), &year(film)])).collect();
        let mut tiles = vec![];
        for (index, film) in fitting.iter().take(shown).enumerate() {
            let tmdb = film["tmdb"].as_i64();
            let mut actions = self.pages(screen, tmdb, text(film, "imdb"), view);
            let mut extra = vec![];
            if let (Some(id), "missing-movies", Ok(server)) = (tmdb, self.command, self.server(screen)) {
                extra.push(view.action("Search for Movie", "open", format!("{}/movie/{id}#search", server.url)));
            }
            if let Some(path) = film["path"].as_str() {
                extra.push(kit::copy(view, "Copy File Path", path, "Copied the path"));
            }
            actions.splice(actions.len().min(1)..actions.len().min(1), extra);
            actions.extend(general.iter().cloned());
            tiles.push(kit::tile(&format!("film-{index}-{}", film["id"]), text(film, "title"), &self.note(film, now), text(film, "poster"), "raycast-image", actions));
        }
        let more = fitting.len() > shown;
        if tiles.is_empty() {
            let (title, message) = match (self.command, films.is_empty(), query.is_empty()) {
                (_, false, false) => ("No Matching Movies", "Try other words, or choose \"All Movies\" in the menu."),
                (_, false, true) => ("No Movies Here", "Choose \"All Movies\" in the menu to see the others."),
                ("upcoming-releases", ..) => ("No Upcoming Releases", "Nothing is due in the next two months."),
                ("missing-movies", ..) => ("No Missing Movies", "All monitored movies are there."),
                ("unmonitored-movies", ..) => ("No Unmonitored Movies", "Radarr watches every movie in your library."),
                _ => ("No Movies", "This Radarr library is empty."),
            };
            tiles.push(ui::empty("Grid.EmptyView", title, message, &general));
        }
        let mut props = self.frame(screen, view);
        props["pagination"] = json!({"hasMore": more});
        ui::node("Grid", props, tiles)
    }

    fn filter(&self, screen: &Value) -> &'static str {
        let wanted = text(screen, "filter");
        self.filters().iter().map(|(value, _)| *value).find(|value| !value.is_empty() && *value == wanted).unwrap_or("all")
    }

    // ---- Searching and adding ----

    async fn lookup(&self, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server(screen)?;
        let term = text(screen, "query").trim().to_owned();
        if term.is_empty() {
            screen["rows"] = json!([]);
            return Ok(());
        }
        let path = format!("/movie/lookup?term={}", sdk::encode_component(&term));
        // The library only marks films that are already there, so its failure is not shown.
        let library = async {
            if screen["known"] == true { None } else { self.fetch(server, "/movie").await.ok() }
        };
        let (found, library) = tokio::join!(self.fetch(server, &path), library);
        let found = found?;
        let found = found.as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Radarr sent an answer that could not be read."))?;
        let rows: Vec<Value> = found.iter().filter(|film| film["tmdbId"].as_i64().is_some_and(|id| id > 0)).take(STEP).map(candidate).collect();
        if let Some(library) = library {
            kit::shelve(screen, array(&library).iter().map(|film| film["tmdbId"].clone()).collect());
            screen["known"] = json!(true);
        }
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw_search(&self, screen: &Value, view: &mut View) -> Value {
        let library = kit::shelved(screen);
        let general = self.general(screen, view);
        let mut rows = vec![];
        for (index, film) in array(&screen["rows"]).iter().enumerate() {
            let body = &film["body"];
            let tmdb = body["tmdbId"].as_i64();
            let there = tmdb.is_some_and(|id| library.iter().any(|known| known.as_i64() == Some(id)));
            let mut actions = if there { self.pages(screen, tmdb, text(body, "imdbId"), view) } else { vec![view.action("Configure & Add", "configure", json!(index))] };
            if !there {
                actions.extend(outside(tmdb, text(body, "imdbId"), view));
            }
            actions.push(view.action("Search in TVDB", "open", kit::address("https://www.thetvdb.com/search", &[("query", text(body, "title"))])));
            actions.extend(general.iter().cloned());
            let mut row = kit::row(&format!("film-{index}"), &titled(body), "", text(film, "poster"), &[if there { "In library" } else { "" }], actions);
            row["children"] = json!([ui::node(kit::ASIDE, json!({"markdown": film["about"]}), vec![])]);
            rows.push(row);
        }
        if rows.is_empty() {
            let (title, message) = if text(screen, "query").trim().is_empty() { ("Search for a Movie", "Type a title, or an ID such as imdb:tt0000001 or tmdb:1.") } else { ("No Results", "Radarr knows no movie of this name.") };
            rows.push(ui::empty("List.EmptyView", title, message, &general));
        }
        let mut props = self.frame(screen, view);
        props["isShowingDetail"] = json!(!array(&screen["rows"]).is_empty());
        ui::node("List", props, rows)
    }

    async fn options(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server(screen)?;
        let (profiles, folders) = tokio::join!(self.fetch(server, "/qualityprofile"), self.fetch(server, "/rootfolder"));
        let (profiles, folders) = (profiles?, folders?);
        let profiles: Vec<Value> = array(&profiles).iter().filter_map(|p| Some(json!([p["id"].as_i64()?.to_string(), show(&p["name"])]))).collect();
        let folders: Vec<Value> = array(&folders).iter().filter_map(|f| f["path"].as_str()).map(|path| json!([path, path])).collect();
        for (list, what) in [(&profiles, "quality profile"), (&folders, "root folder")] {
            if list.is_empty() {
                return Err(Fault::titled("Radarr Is Not Ready", format!("{} has no {what} yet. Add one in Radarr's settings first.", server.name)));
            }
        }
        screen["profiles"] = json!(profiles);
        screen["folders"] = json!(folders);
        screen["saved"] = sdk::read_store(ctx, STORE).await?;
        Ok(())
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (body, saved) = (&screen["body"], &screen["saved"]);
        let wanted = text(saved, "qualityProfileName").trim().to_lowercase();
        let profiles = array(&screen["profiles"]);
        let profile = profiles.iter().find(|p| !wanted.is_empty() && text(&json!({"n": p[1]}), "n").trim().to_lowercase() == wanted).or(profiles.first());
        let on = |name: &str| json!(saved[name] != false);
        let fields = vec![
            kit::describe("Movie", &format!("{} goes to {}.", titled(body), self.name(screen))),
            kit::field("Dropdown", "qualityProfileId", "Quality Profile", screen, profile.map_or(Value::Null, |p| p[0].clone()), json!({"options": screen["profiles"]})),
            kit::field("Dropdown", "rootFolderPath", "Root Folder", screen, screen["folders"][0][0].clone(), json!({"options": screen["folders"]})),
            kit::field("Checkbox", "monitored", "Monitor", screen, on("monitored"), json!({"label": "Watch for releases of this movie"})),
            kit::field("Checkbox", "searchOnAdd", "Search", screen, on("searchOnAdd"), json!({"label": "Search for it right after adding"})),
        ];
        let actions = vec![view.submit("Add Movie", "add", Value::Null), view.action("Cancel", "back", Value::Null)];
        (format!("Add {}", titled(body)), kit::form(fields, actions))
    }

    async fn add(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let values = &payload["formValues"];
        let picked = |list: &str, field: &str| array(&screen[list]).iter().find(|option| option[0].is_string() && option[0] == values[field]).cloned();
        let profile = picked("profiles", "qualityProfileId").ok_or_else(|| Fault::titled("Check the Form", "Choose a quality profile."))?;
        let folder = picked("folders", "rootFolderPath").ok_or_else(|| Fault::titled("Check the Form", "Choose a root folder."))?;
        let mut body = screen["body"].as_object().cloned().unwrap_or_default();
        body.insert("qualityProfileId".into(), json!(kit::int(&profile[0])));
        body.insert("rootFolderPath".into(), folder[0].clone());
        body.insert("monitored".into(), json!(values["monitored"] == true));
        body.insert("addOptions".into(), json!({"searchForMovie": values["searchOnAdd"] == true}));
        let server = self.server(screen)?;
        let request = Request::post(format!("{}/api/v3/movie", server.url), Value::Object(body)).allow_http().header("X-Api-Key", server.key.clone()).timeout(60);
        let reply = request.send().await.map_err(|error| Fault::titled("Not Confirmed", format!("{error} Look into Radarr before you try again.")))?;
        if !reply.ok() {
            let said = reason(&reply);
            return Err(if said.is_empty() || reply.status == 401 { kit::refused(reply.status, &server.name) } else { Fault::titled("Not Added", said) });
        }
        let saved = json!({"monitored": values["monitored"] == true, "searchOnAdd": values["searchOnAdd"] == true, "qualityProfileName": profile[1]});
        // The film is there, so a failure to remember the choices is not reported as one to add it.
        let _ = kit::change(ctx, STORE, move |store| {
            *store = saved;
            Ok(())
        })
        .await;
        Ok(After::Return(format!("Added {}", titled(&screen["body"])), String::new()))
    }

    // ---- The queue ----

    async fn queue(&self, screen: &mut Value) -> Result<(), Fault> {
        let answer = self.fetch(self.server(screen)?, "/queue?page=1&pageSize=200&includeMovie=true").await?;
        let records = answer["records"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Radarr sent an answer that could not be read."))?;
        let now = Utc::now();
        let rows: Vec<Value> = records.iter().filter(|item| item["id"].is_i64()).take(STEP).map(|item| queued(item, now)).collect();
        screen["busy"] = json!(rows.iter().any(|row| row["status"] == "downloading"));
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw_queue(&self, screen: &Value, view: &mut View) -> Value {
        let general = self.general(screen, view);
        let mut rows = vec![];
        for item in array(&screen["rows"]) {
            let mut actions = self.pages(screen, item["tmdb"].as_i64(), text(item, "imdb"), view);
            actions.push(view.action("Remove from Queue", "remove", json!({"id": item["id"], "title": item["title"], "client": item["client"]})));
            kit::key(view, &["ctrl"], "x");
            actions.rotate_right(1);
            actions.extend(general.iter().cloned());
            let mut row = kit::row(&format!("q{}", item["id"]), text(item, "title"), text(item, "film"), text(item, "icon"), &[text(item, "progress"), text(item, "left"), text(item, "tag")], actions);
            row["children"] = json!([ui::node(kit::ASIDE, json!({"markdown": item["about"]}), vec![])]);
            rows.push(row);
        }
        let filled = !rows.is_empty();
        if !filled {
            rows.push(ui::empty("List.EmptyView", "The Queue Is Empty", "Radarr downloads nothing at the moment.", &general));
        }
        ui::node("List", json!({"isShowingDetail": filled, "searchBarPlaceholder": format!("Search the queue of {}", self.name(screen))}), rows)
    }

    async fn remove(&self, ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
        let server = self.server(screen)?;
        let Some(id) = data["id"].as_i64() else { return Ok(After::Redraw) };
        let title = text(data, "title");
        let client = if text(data, "client").is_empty() { "the download client" } else { text(data, "client") };
        let message = format!("\"{title}\" leaves the queue of {}. Radarr also removes it from {client} and deletes the files downloaded so far. Movies already in your library stay.", server.name);
        if !kit::confirm(ctx, "Remove this download?", &message, "Remove").await? {
            return Ok(After::Redraw);
        }
        let url = format!("{}/api/v3/queue/{id}?removeFromClient=true&blocklist=false", server.url);
        let reply = Request::new(Method::DELETE, url).allow_http().header("X-Api-Key", server.key.clone()).timeout(40).send().await;
        let reply = reply.map_err(|error| Fault::titled("Not Confirmed", format!("{error} Refresh to see whether the download is gone.")))?;
        match reply.status {
            200..=299 => Ok(After::Changed("Removed from the Queue".into(), String::new())),
            404 => Ok(After::Changed("It Was Already Gone".into(), String::new())),
            status => {
                let said = reason(&reply);
                Err(if said.is_empty() { kit::refused(status, &server.name) } else { Fault::titled("Not Removed", said) })
            }
        }
    }

    // ---- The servers ----

    /// Whether a server answers, and what it reports about its health.
    async fn check(&self, server: &Server) -> Value {
        if let Err(fault) = self.fetch(server, "/system/status").await {
            return json!({"ok": false, "why": fault.message});
        }
        match self.fetch(server, "/health").await {
            Ok(health) => {
                let entries = |kind: &str| -> Vec<Value> { array(&health).iter().filter(|entry| entry["type"] == kind).take(30).map(|entry| json!({"message": show(&entry["message"]), "source": show(&entry["source"])})).collect() };
                json!({"ok": true, "errors": entries("error"), "warnings": entries("warning")})
            }
            Err(_) => json!({"ok": true}),
        }
    }

    fn draw_status(&self, screen: &Value, view: &mut View) -> Value {
        let current = self.name(&Value::Null);
        let mut sections = vec![];
        for (index, server) in self.all().iter().enumerate() {
            let state = &screen["states"][index];
            let ok = state["ok"] == true;
            let test = view.action("Test Connection", "test", json!(index));
            let quick: Vec<String> = [("View Movie Library", "/movie"), ("View Queue", "/activity/queue"), ("View Calendar", "/calendar")].iter().map(|(title, path)| view.action(title, "open", format!("{}{path}", server.url))).collect();
            let mut first = vec![test, view.action("Open in Browser", "open", server.url.as_str())];
            first.extend(quick.iter().cloned());
            first.push(view.action("Open Settings", "settings", Value::Null));
            first.push(kit::refresh(view));
            let selected = if server.name == current { "Selected" } else { "" };
            let subtitle = if ok { server.url.clone() } else { format!("{}. {}", server.url, text(state, "why")) };
            let mut rows = vec![kit::row(&format!("server-{index}"), &server.name, &subtitle, if ok { "raycast-checkmark" } else { "raycast-xmark" }, &[if ok { "Connected" } else { "Failed" }, selected], first)];
            if state["errors"].is_array() {
                let (errors, warnings) = (array(&state["errors"]), array(&state["warnings"]));
                let mut actions = vec![view.action("Open System Status", "open", format!("{}/system/status", server.url))];
                actions.extend(quick);
                let healthy = errors.is_empty() && warnings.is_empty();
                let summary = if healthy { "Everything works".into() } else { format!("{}, {}", kit::count(errors.len(), "error"), kit::count(warnings.len(), "warning")) };
                rows.push(kit::row(&format!("health-{index}"), "Health Status", &summary, if healthy { "raycast-checkmark" } else { "raycast-warning" }, &[if healthy { "Healthy" } else { "Issues found" }], actions.clone()));
                for (kind, icon, entries) in [("Error", "raycast-xmark", errors), ("Warning", "raycast-warning", warnings)] {
                    for (number, entry) in entries.iter().enumerate() {
                        rows.push(kit::row(&format!("{kind}-{index}-{number}"), text(entry, "message"), text(entry, "source"), icon, &[kind], actions.clone()));
                    }
                }
            }
            sections.push(ui::section(&server.name, rows));
        }
        ui::node("List", json!({"searchBarPlaceholder": "Search Radarr servers"}), sections)
    }
}

fn outside(tmdb: Option<i64>, imdb: &str, view: &mut View) -> Vec<String> {
    let mut actions = vec![];
    if !imdb.is_empty() {
        actions.push(view.action("Open in IMDb", "open", format!("https://imdb.com/title/{}", sdk::encode_component(imdb))));
    }
    if let Some(id) = tmdb {
        actions.push(view.action("Open in TMDB", "open", format!("https://themoviedb.org/movie/{id}")));
    }
    actions
}

/// A search result: what the list shows, and the part of it that Radarr wants back for adding it.
fn candidate(film: &Value) -> Value {
    let names = ["title", "originalTitle", "sortTitle", "status", "overview", "inCinemas", "images", "website", "year", "runtime", "imdbId", "tmdbId", "genres", "ratings"];
    let body: serde_json::Map<String, Value> = names.iter().filter(|name| !film[**name].is_null()).map(|name| ((*name).to_owned(), film[*name].clone())).collect();
    let picture = poster(film);
    let overview = show(&film["overview"]);
    let mut about = format!("# {}\n\n", ui::escape_markdown(&titled(film)));
    if !picture.is_empty() {
        about.push_str(&format!("![Poster]({picture})\n\n"));
    }
    about.push_str(&ui::escape_markdown(&if overview.is_empty() { "No overview available".into() } else { kit::clip(&overview, 150) }));
    about.push_str("\n\n");
    let genres: Vec<String> = array(&film["genres"]).iter().take(3).map(show).collect();
    let runtime = film["runtime"].as_i64().filter(|n| *n > 0).map_or("Unknown".into(), |n| format!("{n} minutes"));
    let cinemas = moment(&film["inCinemas"]).map(|date| date.format("%B %-d, %Y").to_string()).unwrap_or_default();
    about.push_str(&facts(&[
        ("Runtime", runtime), ("Status", show(&film["status"])), ("Genres", genres.join(", ")), ("Studio", show(&film["studio"])),
        ("Ratings", ratings(film)), ("IMDb", show(&film["imdbId"])), ("Website", show(&film["website"])), ("In Cinemas", cinemas), ("Certification", show(&film["certification"])),
    ]));
    json!({"body": body, "poster": picture, "about": about})
}

fn queued(item: &Value, now: DateTime<Utc>) -> Value {
    let (status, tracked) = (show(&item["status"]), show(&item["trackedDownloadStatus"]));
    let ((progress, share), left) = (progress(item), time_left(item, now));
    let icon = match (tracked.as_str(), status.as_str()) {
        ("error", _) => "raycast-xmark",
        ("warning", _) => "raycast-warning",
        (_, "completed") => "raycast-checkmark",
        (_, "downloading") => "raycast-download",
        _ => "raycast-Clock",
    };
    let film = &item["movie"];
    let name = if film.is_object() { titled(film) } else { String::new() };
    let messages: Vec<String> = array(&item["statusMessages"]).iter().flat_map(|entry| array(&entry["messages"])).map(show).take(20).collect();
    let mut about = format!("# {}\n\n", ui::escape_markdown(&show(&item["title"])));
    about.push_str(&facts(&[
        ("Movie", if name.is_empty() { "Not known".into() } else { name.clone() }), ("Status", status.clone()), ("Tracked Status", tracked), ("Protocol", show(&item["protocol"])),
        ("Download Client", show(&item["downloadClient"])), ("Indexer", show(&item["indexer"])), ("Progress", progress.clone()),
        ("Time Left", if left.is_empty() { "Unknown".into() } else { left.clone() }), ("Output Path", show(&item["outputPath"])),
    ]));
    if !messages.is_empty() {
        about.push_str(&format!("\n## Messages\n\n{}\n", ui::escape_markdown(&messages.join(", "))));
    }
    let overview = ui::bounded(text(film, "overview"), 3000);
    if !overview.trim().is_empty() {
        about.push_str(&format!("\n## Overview\n\n{}\n", ui::escape_markdown(&overview)));
    }
    json!({
        "id": item["id"], "title": show(&item["title"]), "film": if name.is_empty() { "Processing" } else { &name }, "icon": icon, "progress": progress, "left": left,
        "tag": if status == "downloading" { &share } else { &status }, "status": status, "client": show(&item["downloadClient"]), "tmdb": film["tmdbId"].as_i64(), "imdb": show(&film["imdbId"]), "about": about,
    })
}

impl App for Radarr {
    fn home(&self) -> Value {
        match self.command {
            "search-movies" => json!({"kind": self.command, "search": kit::REMOTE, "query": self.argument}),
            "download-queue" | "instance-status" => json!({"kind": self.command}),
            _ => json!({"kind": self.command, "search": kit::LOCAL, "grid": true, "filter": "all"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.server(screen)?;
        match text(screen, "kind") {
            "add" => self.options(ctx, screen).await,
            "search-movies" => self.lookup(screen).await,
            "download-queue" => self.queue(screen).await,
            "instance-status" => {
                let mut states = vec![];
                match self.all() {
                    [one, two, ..] => {
                        let (one, two) = tokio::join!(self.check(one), self.check(two));
                        states.extend([one, two]);
                    }
                    [one] => states.push(self.check(one).await),
                    [] => {}
                }
                screen["states"] = json!(states);
                Ok(())
            }
            _ => self.grid(screen).await,
        }
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["shown"] = json!(screen["shown"].as_u64().unwrap_or(0).saturating_add(STEP as u64));
        Ok(())
    }

    /// The queue follows a running download.
    async fn tick(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        Ok(if screen["kind"] == "download-queue" && screen["busy"] == true { After::Reload } else { After::Stay })
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        let name = self.name(screen);
        if screen["grid"] != true {
            return kit::searched(screen, &format!("Search movies on {name}"));
        }
        let mut props = kit::searched(screen, &format!("Search {name}"));
        let filters = self.filters();
        props["columns"] = json!(5);
        props["searchBarAccessory"] = view.dropdown("Filter", self.filter(screen), "filter", filters.into_iter().filter(|(value, _)| !value.is_empty()));
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (title, root) = match text(screen, "kind") {
            "add" => return self.draw_form(screen, view),
            "search-movies" => ("Search Movies", self.draw_search(screen, view)),
            "download-queue" => ("Download Queue", self.draw_queue(screen, view)),
            "instance-status" => ("Instance Status", self.draw_status(screen, view)),
            "upcoming-releases" => ("Upcoming Releases", self.draw_grid(screen, view)),
            "missing-movies" => ("Missing Movies", self.draw_grid(screen, view)),
            "unmonitored-movies" => ("Unmonitored Movies", self.draw_grid(screen, view)),
            _ => ("Movie Library", self.draw_grid(screen, view)),
        };
        (title.into(), root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => {
                screen["filter"] = json!(text(&payload["formValues"], "value"));
                screen["shown"] = json!(STEP);
            }
            "switch" => {
                screen["server"] = data;
                screen["known"] = Value::Null;
                return Ok(After::Reload);
            }
            "configure" => {
                let index = data.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
                if let Some(film) = array(&screen["rows"]).get(index) {
                    let form = json!({"kind": "add", "server": screen["server"], "body": film["body"]});
                    // The library changes, so it is read again afterwards.
                    screen["known"] = Value::Null;
                    return Ok(After::Push(form));
                }
            }
            "add" => return self.add(ctx, payload, screen).await,
            "remove" => return self.remove(ctx, &data, screen).await,
            "test" => {
                let index = data.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
                let Some(server) = self.all().get(index) else { return Ok(After::Redraw) };
                let state = self.check(server).await;
                let (ok, why) = (state["ok"] == true, text(&state, "why").to_owned());
                if let Some(known) = screen["states"].as_array_mut().and_then(|states| states.get_mut(index)) {
                    *known = state;
                }
                return if ok { Ok(After::Said("Connected".into(), format!("{} answers", server.name))) } else { Err(Fault::titled("Connection Failed", why)) };
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Radarr::new(command, payload), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: &str) -> DateTime<Utc> {
        moment(&json!(day)).unwrap()
    }

    #[test]
    fn the_servers_come_from_the_settings() {
        let mut preferences = json!({"primaryInstanceName": "Main", "primaryInstanceUrl": "http://nas:7878/radarr/", "primaryInstanceApiKey": "k", "secondaryInstanceName": "B", "secondaryInstanceUrl": "https://b.example", "secondaryInstanceApiKey": "k2", "activeInstance": "secondary"});
        let of = |preferences: &Value| Radarr::new("movie-library", &json!({"preferences": preferences}));
        assert_eq!((of(&preferences).all()[0].url.as_str(), of(&preferences).all().len(), of(&preferences).active), ("http://nas:7878/radarr", 1, 0));
        preferences["enableSecondaryInstance"] = json!(true);
        assert_eq!((of(&preferences).all().len(), of(&preferences).name(&json!({}))), (2, "B".into()));
        for bad in ["nas:7878", "ftp://nas", "http://u:p@nas", ""] {
            preferences["primaryInstanceUrl"] = json!(bad);
            assert!(of(&preferences).server(&json!({})).unwrap_err().setup, "{bad}");
        }
    }

    #[test]
    fn releases_are_classified_by_date() {
        let now = at("2026-06-01");
        let film = json!({"cinemas": "2026-05-01T00:00:00Z", "digital": "2026-07-01", "disc": "2026-08-01"});
        assert_eq!((next_release(&film, now), availability(&film, now)), (Some(at("2026-07-01")), "missing"));
        let old = json!({"cinemas": "2020-05-01", "disc": "2020-08-01"});
        assert_eq!(next_release(&old, now), Some(at("2020-05-01")));
        assert_eq!((availability(&json!({"cinemas": "2027-01-01"}), now), availability(&json!({"cinemas": "soon"}), now)), ("upcoming", "not-released"));
    }

    #[test]
    fn downloads_say_how_far_they_are() {
        let now = at("2026-06-01");
        assert_eq!(progress(&json!({"size": 2048, "sizeleft": 512})), ("1.5 KB / 2.0 KB (75%)".into(), "75%".into()));
        assert_eq!(progress(&json!({"size": 0})).0, "Unknown size");
        assert_eq!(time_left(&json!({"timeleft": "00:10:00"}), now), "00:10:00");
        assert_eq!(time_left(&json!({"timeleft": "00:00:00", "estimatedCompletionTime": "2026-06-01T02:05:00Z"}), now), "2h 5m");
        assert_eq!(time_left(&json!({"estimatedCompletionTime": "2020-01-01"}), now), "");
        assert_eq!(queued(&json!({"id": 1, "movie": null}), now)["film"], "Processing");
    }

    #[test]
    fn a_result_keeps_what_adding_needs() {
        let film = candidate(&json!({"title": "Дом *x*", "year": 2020, "tmdbId": 5, "studio": "S", "ratings": {"imdb": {"value": 7.25}, "rottenTomatoes": {"value": 90}}, "images": [{"coverType": "poster", "url": "/local.jpg"}]}));
        assert_eq!((&film["body"]["tmdbId"], film["body"].get("studio"), text(&film, "poster")), (&json!(5), None, ""));
        assert!(text(&film, "about").contains("Дом \\*x\\*") && text(&film, "about").contains("90%"));
    }
}
