//! Sonarr, a manager for TV series on the user's own server.
mod rows;
mod server;

use crate::kit::{self, array, icon, line, note, tag, text, After, App, Fact, Fault, Row, View, Why};
use chrono::{Days, Local, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use server::Server;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "instance";
/// Rows that are added each time the end is reached.
const PAGE: usize = 150;

struct Sonarr {
    command: String,
    servers: Vec<Server>,
    /// The server the settings name.
    preferred: &'static str,
    incomplete: Option<String>,
    days: u64,
}

/// The words of a command.
struct Words {
    title: &'static str,
    search: &'static str,
    section: &'static str,
    unit: &'static str,
    /// Title of the empty list, and why it is empty.
    empty: (&'static str, &'static str),
    /// The menu beside the search field.
    menu: &'static str,
    filters: &'static [(&'static str, &'static str)],
    tiles: bool,
}

fn words(command: &str) -> Words {
    const NONE: &[(&str, &str)] = &[];
    let list = |title, search, section, unit, empty, menu, filters| Words { title, search, section, unit, empty, menu, filters, tiles: false };
    match command {
        "search-series" => list("Search Series", "Search for TV series", "Results", "series", ("No Series Found", "Try a different search term."), "", NONE),
        "series-library" => Words { tiles: true, ..list("Series Library", "Search series", "Series", "series", ("No Series Found", "Your library is empty."), "Filter by Status", &[("all", "All Series"), ("available", "With Files"), ("missing", "Missing Episodes")]) },
        "unmonitored-series" => Words {
            tiles: true,
            ..list("Unmonitored Series", "Search unmonitored series", "Series", "series", ("No Unmonitored Series", "All series in your library are being monitored."), "Filter by Availability", &[("all", "All Series"), ("available", "With Files"), ("missing", "Missing Files")])
        },
        "download-queue" => list("Download Queue", "Search downloads", "Download Queue", "items", ("Queue is Empty", "No active downloads or queued episodes."), "", NONE),
        "history" => list("History", "Search history by series, episode or release title", "Recent History", "events", ("No History Events", "No recent activity found."), "Filter by Event Type", &[("all", "All Events")]),
        "blocklist" => list("Blocklist", "Search blocked releases", "Blocked Releases", "items", ("Blocklist is Empty", "No blocked releases found."), "Filter by Protocol", &[("all", "All Protocols")]),
        "missing-episodes" => list("Missing Episodes", "Search missing episodes", "Missing Episodes", "episodes", ("No Missing Episodes", "All monitored episodes have files."), "Filter by Status", &[("all", "All Episodes"), ("missing", "Missing (Aired)"), ("upcoming", "Upcoming"), ("unreleased", "Not Released")]),
        _ => list("Upcoming Shows", "Search upcoming episodes", "Upcoming Episodes", "episodes", ("No Upcoming Episodes", "Nothing airs in the chosen number of days."), "", NONE),
    }
}

impl Sonarr {
    /// The server that was chosen last. A choice made before the setting was changed no longer counts.
    async fn current(&self, ctx: &ExtensionContext) -> Result<&Server, Fault> {
        let saved = sdk::read_store(ctx, STORE).await?;
        let wanted = if saved["preferred"] == self.preferred { text(&saved, "chosen") } else { self.preferred };
        Ok(self.server(wanted))
    }

    fn server(&self, id: &str) -> &Server {
        self.servers.iter().find(|server| server.id == id).unwrap_or(&self.servers[0])
    }

    /// The server the rows on the screen came from.
    fn shown(&self, screen: &Value) -> &Server {
        self.server(text(&screen["server_used"], "id"))
    }

    async fn library(&self, server: &Server) -> Result<Value, Fault> {
        Ok(array(&server.get("/series").await?).iter().map(|series| series["tvdbId"].clone()).collect())
    }

    async fn rows(&self, server: &Server, screen: &mut Value, why: Why) -> Result<Value, Fault> {
        let list = |path: &str, sort: &str| format!("/{path}?page=1&pageSize=100&sortKey={sort}&sortDirection=descending&includeSeries=true");
        let site = server.url.as_str();
        Ok(match self.command.as_str() {
            "series-library" => rows::library(&server.get("/series").await?, site, false),
            "unmonitored-series" => rows::library(&server.get("/series").await?, site, true),
            "download-queue" => {
                let raw = server.get("/queue?includeEpisode=true&includeSeries=true").await?;
                screen["live"] = json!(array(&raw["records"]).iter().any(|item| item["status"] == "downloading"));
                rows::queue(&raw, site)
            }
            "history" => rows::history(&server.get(&format!("{}&includeEpisode=true", list("history", "date"))).await?, site),
            "blocklist" => rows::blocklist(&server.get(&list("blocklist", "date")).await?, site),
            "missing-episodes" => rows::missing(&server.get(&list("wanted/missing", "airDateUtc")).await?, site, Utc::now()),
            "search-series" => {
                let term = text(screen, "query").trim().to_owned();
                let long = term.chars().count() >= 3;
                let path = format!("/series/lookup?term={}", sdk::encode_component(&term));
                if why == Why::Asked || !screen["library"].is_array() {
                    screen["library"] = self.library(server).await?;
                }
                if long { rows::found(&server.get(&path).await?, array(&screen["library"]), server.id) } else { json!([]) }
            }
            _ => {
                let today = Local::now().date_naive();
                let end = today.checked_add_days(Days::new(self.days)).unwrap_or(today);
                rows::calendar(&server.get(&format!("/calendar?start={today}&end={end}&includeSeries=true&includeEpisodeFile=true&includeEpisodeImages=true")).await?, site, Utc::now())
            }
        })
    }

    /// Version and health of every server.
    async fn states(&self) -> Value {
        let check = |server: &Server| {
            let server = server.clone();
            async move {
                let (about, health) = tokio::join!(server.ask(Method::GET, "/system/status", None, 8), server.ask(Method::GET, "/health", None, 8));
                let error = about.as_ref().err().map(|fault| fault.message.clone());
                let about = about.ok().map(|about| json!({"version": line(&about, "version"), "system": line(&about, "osName")}));
                let health = health.ok().map(|checks| {
                    let checks = array(&checks).iter().filter(|check| check["type"] == "error" || check["type"] == "warning");
                    let mut checks: Vec<Value> = checks.map(|check| json!({"error": check["type"] == "error", "message": line(check, "message"), "source": line(check, "source")})).collect();
                    checks.sort_by_key(|check| check["error"] != true);
                    json!(checks)
                });
                json!({"id": server.id, "name": server.name, "url": server.url, "about": about, "error": error, "health": health})
            }
        };
        match self.servers.as_slice() {
            [one, two, ..] => {
                let (one, two) = tokio::join!(check(one), check(two));
                json!([one, two])
            }
            [one] => json!([check(one).await]),
            [] => json!([]),
        }
    }

    fn switches(&self, screen: &Value, view: &mut View) -> Vec<String> {
        let used = text(&screen["server_used"], "id");
        let mut actions = vec![];
        for server in self.servers.iter().filter(|server| server.id != used) {
            actions.push(view.action(&format!("Switch to {}", server.name), "switch", server.id));
            kit::key(view, &["cmd", "shift"], "i");
        }
        actions
    }

    async fn order(&self, screen: &Value, body: Value, said: &str) -> Result<After, Fault> {
        let answer = self.shown(screen).ask(Method::POST, "/command", Some(body), 15).await?;
        let state = line(&answer, "status");
        Ok(After::Changed(said.into(), if state.is_empty() { state } else { format!("Status: {state}") }))
    }

    async fn add(&self, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let folder = array(&screen["folders"]).iter().find(|folder| folder[0] == form["rootFolderPath"]).cloned();
        let profile = array(&screen["profiles"]).iter().find(|profile| profile[0] == form["qualityProfileId"]).cloned();
        let (Some(folder), Some(profile)) = (folder, profile.and_then(|profile| profile[0].as_str()?.parse::<i64>().ok())) else {
            return Err(kit::invalid(screen, payload, &[("rootFolderPath", "Choose a root folder and a quality profile.".into())]));
        };
        let on = |key: &str| form[key] == true;
        let mut body = screen["series"].clone();
        if let Some(body) = body.as_object_mut() {
            body.remove("year");
        }
        body["seasons"] = array(&screen["series"]["seasons"]).iter().map(|season| json!({"seasonNumber": season["seasonNumber"], "monitored": on("monitored")})).collect();
        body["qualityProfileId"] = json!(profile);
        body["rootFolderPath"] = folder[0].clone();
        body["monitored"] = json!(on("monitored"));
        body["seasonFolder"] = json!(on("seasonFolder"));
        body["addOptions"] = json!({"searchForMissingEpisodes": on("searchOnAdd"), "searchForCutoffUnmetEpisodes": false});
        let name = line(&body, "title");
        if let Err(fault) = self.shown(screen).ask(Method::POST, "/series", Some(body), 30).await {
            kit::invalid(screen, payload, &[]);
            return Err(fault);
        }
        Ok(After::Done("Series Added".into(), name))
    }
}

fn facts(row: &Value) -> Vec<Fact<'_>> {
    array(&row["facts"]).iter().map(|fact| fact[0].as_str().map_or(Fact::Line, |title| Fact::Label(title, fact[1].as_str().unwrap_or_default().to_owned()))).collect()
}

fn picture(row: &Value) -> Value {
    let poster = text(row, "poster");
    if poster.is_empty() { icon(row["glyph"][0].as_str().unwrap_or("video"), row["glyph"][1].as_str().unwrap_or("secondary-text")) } else { json!({"source": poster}) }
}

fn actions(row: &Value, tile: bool, view: &mut View, shared: &[String]) -> Vec<String> {
    let mut ids = vec![];
    for act in array(&row["acts"]) {
        let (title, verb) = (act[0].as_str().unwrap_or_default(), act[1].as_str().unwrap_or_default());
        ids.push(if act[5] == true { kit::danger(view, title, verb, act[2].clone()) } else { view.action(title, verb, act[2].clone()) });
        let modifiers: Vec<&str> = array(&act[3]).iter().filter_map(Value::as_str).collect();
        kit::key(view, &modifiers, act[4].as_str().unwrap_or_default());
    }
    for (index, link) in array(&row["links"]).iter().enumerate() {
        ids.push(view.action(link[0].as_str().unwrap_or_default(), "open", link[1].clone()));
        if index == 0 {
            kit::key(view, &["cmd"], "o");
        }
    }
    if tile {
        ids.push(view.action("View Details", "push", json!({"kind": "details", "title": row["title"], "page": row["page"], "facts": row["facts"], "links": row["links"], "copy": row["copy"]})));
        kit::key(view, &["cmd"], "d");
    }
    if let (Some(title), Some(what)) = (row["copy"][0].as_str(), row["copy"][1].as_str().filter(|what| !what.is_empty())) {
        ids.push(kit::copy(view, title, what, "Copied"));
        kit::key(view, &["cmd"], "c");
    }
    ids.extend_from_slice(shared);
    ids
}

fn draw_rows(screen: &Value, view: &mut View, shared: &[String], several: bool) -> Value {
    let kind = text(screen, "kind");
    let words = words(kind);
    let (query, filter) = (text(screen, "query").trim().to_lowercase(), text(screen, "filter"));
    let all = array(&screen["rows"]);
    let mut choices: Vec<(String, String)> = words.filters.iter().map(|(value, title)| ((*value).into(), (*title).into())).collect();
    if choices.len() == 1 {
        let mut kinds: Vec<&str> = all.iter().flat_map(|row| array(&row["groups"])).filter_map(Value::as_str).filter(|kind| !kind.is_empty()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        choices.extend(kinds.into_iter().map(|kind| (kind.to_owned(), rows::event(kind))));
    }
    // The chosen kind may be gone after a reload.
    let filter = if choices.iter().any(|(value, _)| value == filter) { filter } else { "all" };
    let looks_up = kind == "search-series";
    let fits = |row: &&Value| (filter == "all" || array(&row["groups"]).iter().any(|group| group == filter)) && (looks_up || query.is_empty() || text(row, "words").contains(&query));
    let found: Vec<&Value> = all.iter().filter(fits).collect();
    let shown = PAGE.saturating_mul(screen["pages"].as_u64().and_then(|pages| usize::try_from(pages).ok()).unwrap_or(1));
    let mut items: Vec<Value> = found
        .iter()
        .take(shown)
        .map(|row| {
            let ids = actions(row, words.tiles, view, shared);
            if words.tiles {
                let mut tile = kit::tile(text(row, "id"), text(row, "title"), text(row, "subtitle"), picture(row), ids);
                tile["props"]["accessory"] = json!({"tooltip": row["tip"]});
                return tile;
            }
            let mut item = Row { id: text(row, "id"), title: text(row, "title"), subtitle: text(row, "subtitle"), icon: picture(row), accessories: array(&row["extras"]).to_vec(), actions: ids, ..Row::default() }.build();
            if !looks_up {
                kit::aside(&mut item, text(row, "page"), facts(row));
            }
            item
        })
        .collect();
    let prefix = if words.tiles { "Grid" } else { "List" };
    if items.is_empty() {
        let (title, why) = match () {
            () if looks_up && query.chars().count() < 3 => ("Search for TV Series", "Enter at least 3 characters to start searching."),
            () if looks_up => words.empty,
            () if !query.is_empty() => ("No Results", "Nothing here matches your search."),
            () if filter != "all" => (words.empty.0, "Nothing matches this filter."),
            () => words.empty,
        };
        items.push(ui::empty(&format!("{prefix}.EmptyView"), title, why, shared));
    } else {
        let mut section = ui::section(words.section, std::mem::take(&mut items));
        section["type"] = json!(format!("{prefix}.Section"));
        section["props"]["subtitle"] = json!(format!("{} {}", found.len(), words.unit));
        items.push(section);
    }
    let search = if several { format!("{} on {}", words.search, text(&screen["server_used"], "name")) } else { words.search.to_owned() };
    let mut props = json!({
        "searchBarPlaceholder": search, "actionIds": shared, "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"),
        "pagination": {"hasMore": found.len() > shown, "pageSize": PAGE},
    });
    if words.tiles {
        props["columns"] = json!(5);
    } else if !looks_up {
        props["isShowingDetail"] = json!(true);
    }
    if choices.len() > 1 {
        props["searchBarAccessory"] = view.dropdown(words.menu, filter, "filter", choices.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    }
    ui::node(prefix, props, items)
}

fn draw_states(screen: &Value, view: &mut View, shared: &[String]) -> Value {
    let mut sections = vec![];
    for state in array(&screen["states"]) {
        let (url, about, health) = (text(state, "url"), &state["about"], array(&state["health"]));
        let mut usual = vec![view.action("Test Connection", "test", state["id"].clone())];
        for (title, path) in [("Open Sonarr", ""), ("Open Calendar", "/calendar"), ("Open Queue", "/activity/queue")] {
            usual.push(view.action(title, "open", format!("{url}{path}")));
        }
        usual.push(kit::copy(view, "Copy URL", url, "Address copied"));
        usual.extend_from_slice(shared);
        let mut system = vec![view.action("Open System Status", "open", format!("{url}/system/status"))];
        system.extend_from_slice(&usual);
        let mut rows = vec![];
        let mut row = |title: &str, subtitle: &str, icon: Value, extra: Value, system_row: bool| {
            let id = format!("{}-{}", text(state, "id"), rows.len());
            rows.push(Row { id: &id, title, subtitle, icon, accessories: vec![extra], actions: if system_row { system.clone() } else { usual.clone() }, ..Row::default() }.build());
        };
        let connected = about.is_object();
        let said = if connected { format!("Connected (v{})", text(about, "version")) } else { "Connection Failed".into() };
        row("Connection Status", "", if connected { icon("check-circle", "green") } else { icon("xmark", "red") }, note(said), false);
        row("Instance URL", url, icon("link", "secondary-text"), if url.starts_with("https:") { tag("HTTPS", "green") } else { tag("HTTP", "orange") }, false);
        if let Some(error) = state["error"].as_str() {
            row("Status Message", error, icon("warning", "red"), Value::Null, false);
        }
        if connected {
            row("Sonarr Version", text(about, "version"), icon("document", "blue"), note(text(about, "system")), true);
        }
        if state["health"].is_array() {
            let errors = health.iter().filter(|check| check["error"] == true).count();
            let warnings = health.len() - errors;
            let count = |count: usize, what: &str| format!("{count} {what}{}", if count == 1 { "" } else { "s" });
            let color = if errors > 0 { "red" } else if warnings > 0 { "orange" } else { "green" };
            let (words, label, glyph) = if health.is_empty() { ("All systems operational".into(), "Healthy", "check-circle") } else { (format!("{}, {}", count(errors, "error"), count(warnings, "warning")), "Issues Found", "warning") };
            row("Health Status", &words, icon(glyph, color), tag(label, color), true);
        }
        for check in health {
            let (label, color, glyph) = if check["error"] == true { ("Error", "red", "xmark") } else { ("Warning", "orange", "warning") };
            row(text(check, "message"), text(check, "source"), icon(glyph, color), tag(label, color), true);
        }
        let mut section = ui::section(text(state, "name"), rows);
        if screen["server_used"]["id"] == state["id"] {
            section["props"]["subtitle"] = json!("Active");
        }
        sections.push(section);
    }
    if let Some(lacks) = screen["incomplete"].as_str() {
        let row = Row { id: "incomplete", title: "Second Instance Not Usable", subtitle: lacks, icon: icon("warning", "orange"), accessories: vec![tag("Incomplete", "orange")], actions: shared.to_vec(), ..Row::default() };
        sections.push(ui::section("Second Instance", vec![row.build()]));
    }
    kit::list(sections, json!({"searchBarPlaceholder": "Search Sonarr instances", "actionIds": shared}))
}

fn draw_form(screen: &Value, view: &mut View) -> Value {
    let (series, server) = (&screen["series"], text(&screen["server_used"], "name"));
    let (folders, profiles) = (array(&screen["folders"]), array(&screen["profiles"]));
    let refresh = kit::refresh(view);
    if folders.is_empty() || profiles.is_empty() {
        return kit::form(vec![kit::describe("Configuration Required", "Set up a root folder and a quality profile in Sonarr before you add series.")], vec![refresh]);
    }
    let year = series["year"].as_u64().filter(|year| *year > 0).map(|year| format!(" ({year})")).unwrap_or_default();
    let submit = view.submit("Add Series", "add", Value::Null);
    let check = |id: &str, label: &str, on: bool| kit::field("Checkbox", id, "", screen, json!(on), json!({"label": label}));
    kit::form(
        vec![
            kit::describe(&format!("Add Series to {server}"), &format!("Adding: {}{year}", line(series, "title"))),
            kit::field("Dropdown", "rootFolderPath", "Root Folder", screen, folders[0][0].clone(), json!({"options": folders})),
            kit::field("Dropdown", "qualityProfileId", "Quality Profile", screen, profiles[0][0].clone(), json!({"options": profiles})),
            check("monitored", "Monitor Series", true),
            check("seasonFolder", "Use Season Folders", true),
            check("searchOnAdd", "Search for Missing Episodes on Add", false),
        ],
        vec![submit, refresh],
    )
}

impl App for Sonarr {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command, "server": self.command != "instance-status", "filter": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, why: Why) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "details" {
            return Ok(());
        }
        // A form belongs to the server that found the series.
        let server = if kind == "add" { self.server(text(screen, "from")) } else { self.current(ctx).await? };
        screen["server_used"] = json!({"id": server.id, "name": server.name});
        match kind.as_str() {
            "instance-status" => {
                screen["states"] = self.states().await;
                screen["incomplete"] = json!(self.incomplete);
            }
            "add" => {
                let (folders, profiles) = tokio::join!(server.get("/rootfolder"), server.get("/qualityprofile"));
                screen["folders"] = array(&folders?).iter().map(|folder| text(folder, "path")).filter(|path| !path.is_empty()).map(|path| json!([path, path])).collect();
                screen["profiles"] = array(&profiles?).iter().map(|profile| json!([kit::id(&profile["id"]), line(profile, "name")])).collect();
            }
            _ => {
                let looks_up = kind == "search-series" && why == Why::Search;
                // The rows are filtered while they are drawn.
                if matches!(why, Why::Search | Why::More) && !looks_up && screen["rows"].is_array() {
                    return Ok(());
                }
                let found = self.rows(server, screen, why).await;
                screen["rows"] = found.as_ref().cloned().unwrap_or_default();
                found?;
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "details" => {
                let ids = actions(&json!({"links": screen["links"], "copy": screen["copy"]}), false, view, &[]);
                return (text(screen, "title").to_owned(), kit::detail(text(screen, "page"), facts(screen), ids));
            }
            "add" => return ("Add Series".into(), draw_form(screen, view)),
            _ => {}
        }
        let mut shared = vec![kit::refresh(view)];
        shared.extend(self.switches(screen, view));
        shared.push(view.action("Open Extension Settings", "settings", Value::Null));
        if screen["kind"] == "instance-status" {
            return ("Instance Status".into(), draw_states(screen, view, &shared));
        }
        (words(text(screen, "kind")).title.into(), draw_rows(screen, view, &shared, self.servers.len() > 1))
    }

    fn ways_out(&self, screen: &Value, view: &mut View) -> Vec<String> {
        if screen["kind"] == "add" { vec![] } else { self.switches(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => {
                screen["filter"] = json!(text(&payload["formValues"], "value"));
                screen["pages"] = json!(1);
                Ok(After::Redraw)
            }
            "switch" => {
                let choice = json!({"chosen": data, "preferred": self.preferred});
                kit::change(ctx, STORE, move |store| {
                    *store = choice;
                    Ok(())
                })
                .await?;
                screen["filter"] = json!("all");
                // Ids of one server mean nothing to the other.
                screen["library"] = Value::Null;
                Ok(After::Reload)
            }
            "test" => {
                screen["states"] = self.states().await;
                let state = array(&screen["states"]).iter().find(|state| state["id"] == data).cloned().unwrap_or_default();
                match state["error"].as_str() {
                    Some(error) => Err(Fault::titled("Connection Failed", error)),
                    None => Ok(After::Said(format!("Connected to {}", text(&state, "name")), format!("Sonarr v{}", text(&state["about"], "version")))),
                }
            }
            "search-episode" => self.order(screen, json!({"name": "EpisodeSearch", "episodeIds": [data["id"]]}), "Episode Search Queued").await,
            "search-season" => self.order(screen, json!({"name": "SeasonSearch", "seriesId": data["series"], "seasonNumber": data["season"]}), "Season Search Queued").await,
            "monitor" => {
                let on = data["on"] == true;
                let (title, what, button) = if on { ("Enable monitoring?", "Sonarr starts to monitor this episode and may download it", "Enable") } else { ("Disable monitoring?", "Sonarr stops monitoring this episode and will not download it", "Disable") };
                if !kit::confirm(ctx, title, &format!("{what}: {}", text(&data, "name")), button).await? {
                    return Ok(After::Stay);
                }
                self.shown(screen).ask(Method::PUT, "/episode/monitor", Some(json!({"episodeIds": [data["id"]], "monitored": on})), 15).await?;
                Ok(After::Changed(if on { "Monitoring Enabled" } else { "Monitoring Disabled" }.into(), text(&data, "name").to_owned()))
            }
            "remove" => {
                let block = data["block"] == true;
                let id = data["id"].as_i64().ok_or("Sonarr gave this download no number")?;
                let (title, button) = if block { ("Remove and blocklist this download?", "Remove & Blocklist") } else { ("Remove this download from the queue?", "Remove") };
                let message = format!(
                    "{}\n\nIt is also removed from the download client, and the files downloaded so far are deleted.{}",
                    text(&data, "name"),
                    if block { " Sonarr will not grab this release again." } else { "" }
                );
                if !kit::confirm(ctx, title, &message, button).await? {
                    return Ok(After::Stay);
                }
                self.shown(screen).ask(Method::DELETE, &format!("/queue/{id}?blocklist={block}"), None, 15).await?;
                Ok(After::Changed(if block { "Removed and Blocklisted" } else { "Removed From the Queue" }.into(), text(&data, "name").to_owned()))
            }
            "add" => self.add(screen, payload).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let sonarr = Sonarr {
        command: command.to_owned(),
        servers: server::all(preferences),
        preferred: if text(preferences, "activeInstance") == "secondary" { "secondary" } else { "primary" },
        incomplete: server::incomplete(preferences),
        days: text(preferences, "futureDays").parse().ok().filter(|days| (1..=366).contains(days)).unwrap_or(14),
    };
    kit::serve(&sonarr, ctx, op, payload, state).await
}
