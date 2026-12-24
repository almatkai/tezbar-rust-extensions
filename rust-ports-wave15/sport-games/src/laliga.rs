//! LaLiga: tables, matches, clubs and players from the public pages of laliga.com.
//!
//! What the pages do not carry, which is full squads, old tables and all matches of the cups,
//! comes from LaLiga's data service. That needs the key from the settings, and the service no
//! longer accepts the key that the settings start with.
use crate::shared::{self, age, first, id, int, list, show, Step};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "LaLiga";
const SITE: &str = "https://www.laliga.com/en-GB";
const API: &str = "https://apim.laliga.com/public-service/api/v1";
const PAGE_LIMIT: usize = 12 * 1024 * 1024;
const AT_ONCE: usize = 4;
/// A cup without the data service is read from the pages of so many clubs.
const CUP_CLUBS: usize = 6;
const FIRST_SEASON: i64 = 2013;
const NO_KEY: &str = "LaLiga's data service did not accept the API key";

/// Address part and title of the leagues.
const LEAGUES: [(&str, &str); 3] = [
    ("laliga-easports", "LALIGA EA SPORTS"),
    ("laliga-hypermotion", "LALIGA HYPERMOTION"),
    ("futbol-femenino", "Liga F"),
];
const CUPS: [(&str, &str); 4] = [
    ("champions-league", "Champions League"),
    ("europa-league", "Europa League"),
    ("europa-conference-league", "Conference League"),
    ("copa-del-rey", "Copa del Rey"),
];

// ---- Pages and service ----

fn pick(from: &Value, keys: &[&str]) -> Value {
    keys.iter().map(|key| ((*key).to_owned(), from[*key].clone())).collect::<serde_json::Map<_, _>>().into()
}

/// The parts of a match that rows show.
fn slim_match(game: &Value) -> Value {
    let mut kept = pick(game, &["slug", "date", "time", "status", "home_score", "away_score"]);
    for side in ["home_team", "away_team"] {
        kept[side] = json!({
            "slug": game[side]["slug"], "nickname": game[side]["nickname"], "shield": game[side]["shield"]["url"],
        });
    }
    kept["venue"] = game["venue"]["name"].clone();
    kept["week"] = json!(first(&[show(&game["gameweek"]["name"])]));
    kept["competition"] = pick(&game["competition"], &["slug", "name"]);
    kept
}

async fn page(path: &str, max_age: Duration, keys: &'static [&'static str]) -> Result<Arc<Value>, String> {
    let url = format!("{SITE}/{path}");
    shared::cached(&url, max_age, async {
        let reply = shared::send(SERVICE, web::Request::get(&url).follow().limit(PAGE_LIMIT).timeout(20)).await?;
        let read = move || {
            let data: Value = serde_json::from_str(shared::embedded(&reply.body, "__NEXT_DATA__")?).ok()?;
            let mut kept = pick(&data["props"]["pageProps"], keys);
            if kept["matches"].is_array() {
                kept["matches"] = list(&kept["matches"]).iter().map(slim_match).collect();
            }
            Some(kept)
        };
        let read = tokio::task::spawn_blocking(read).await.ok().flatten();
        read.ok_or_else(|| "LaLiga's page has changed and cannot be read".to_owned())
    })
    .await
}

/// Asks the data service. A refused key gives `NO_KEY`.
async fn api(key: &str, path: &str, query: &[(&str, &str)], max_age: Duration) -> Result<Arc<Value>, String> {
    let key = key.trim();
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(NO_KEY.into());
    }
    let url = shared::address(&format!("{API}/{path}"), query);
    shared::cached(&url, max_age, async {
        let request = web::Request::get(&url).header("Ocp-Apim-Subscription-Key", key).header("Content-Language", "en");
        let reply = request.limit(PAGE_LIMIT).timeout(20).send().await?;
        match reply.status {
            401 | 403 => Err(NO_KEY.into()),
            404 => Err("LaLiga has no such data".into()),
            _ => reply.success()?.json(),
        }
    })
    .await
}

// ---- Seasons ----

/// 2026 as "2026-27", the way addresses write it.
fn season_name(year: i64) -> String {
    format!("{year}-{:02}", (year + 1).rem_euclid(100))
}

/// The name of a league season in the data service. Sponsors changed over time.
fn subscription(league: &str, year: i64) -> String {
    let name = match (league, year >= 2023) {
        ("laliga-easports", false) => "laliga-santander",
        ("laliga-hypermotion", false) => "laliga-smartbank",
        ("futbol-femenino", _) => "primera-division-femenina",
        (name, _) => name,
    };
    format!("{name}-{year}")
}

fn league(screen: &Value) -> &'static (&'static str, &'static str) {
    let wanted = ui::text(screen, "comp");
    LEAGUES.iter().find(|(key, _)| *key == wanted).unwrap_or(&LEAGUES[0])
}

fn league_choice(view: &mut ui::View, selected: &str) -> Value {
    // Another league has other matchdays; the season goes back to the current one too.
    let action = view.callback("set", json!({"$key": "comp", "$save": "league", "season": 0, "week": 0}));
    let options = LEAGUES.iter().map(|(key, title)| ui::node("List.Dropdown.Item", json!({"value": key, "title": title}), vec![]));
    ui::node("List.Dropdown", json!({"tooltip": "League", "value": selected, "actionId": action}), options.collect())
}

/// The current season by the calendar: a new one starts in July.
fn this_season() -> i64 {
    use chrono::Datelike;
    let today = shared::today();
    i64::from(today.year()) - i64::from(today.month() < 7)
}

// ---- Tables ----

async fn table(state: &mut Value, screen: &Value, key: &str, club: &str, fresh: bool) -> Result<Value, String> {
    let (league, name) = league(screen);
    let year = int(&screen["season"]).unwrap_or(0);
    let mut view = ui::View::default();
    let dropdown = league_choice(&mut view, league);
    let mut common = vec![
        view.action("Choose Season", "push", json!({"v": "seasons"})),
        view.action("Open Table on LaLiga", "open", format!("{SITE}/{league}/standing")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let data = if year == 0 || year == this_season() {
        page(&format!("{league}/standing"), age(fresh), &["standings"]).await?
    } else {
        match api(key, &format!("subscriptions/{}/standing", subscription(league, year)), &[], age(fresh)).await {
            Err(reason) if reason == NO_KEY => {
                common.insert(0, view.action("Show Current Season", "set", json!({"season": 0})));
                common.insert(1, view.action("Open Settings", "settings", Value::Null));
                let title = format!("{name} {}", season_name(year));
                let text = "Tables of past seasons need a working LaLiga API key. The key in the extension settings was not accepted.";
                return Ok(shared::notice(state, view, &title, text, &common, Some(dropdown)));
            }
            other => other?,
        }
    };
    let title = format!("{name} {}", season_name(if year == 0 { this_season() } else { year }));
    let rows: Vec<Value> = list(&data["standings"])
        .iter()
        .take(60)
        .enumerate()
        .map(|(index, row)| {
            let team = &row["team"];
            let slug = id(&team["slug"]);
            let n = |field: &str| int(&row[field]).unwrap_or(0);
            let mut actions = vec![];
            if !slug.is_empty() {
                actions.push(view.action("Show Club", "push", json!({"v": "club", "slug": slug})));
                actions.push(view.action("Show Matches", "push", json!({"v": "fixtures", "slug": slug, "name": show(&team["nickname"])})));
            }
            actions.extend_from_slice(&common);
            let moved = match n("previous_position") - n("position") {
                _ if n("previous_position") == 0 => String::new(),
                up if up > 0 => format!("▲ {up}"),
                0 => String::new(),
                down => format!("▼ {}", -down),
            };
            let star = if !slug.is_empty() && slug == club { " ★" } else { "" };
            shared::row(
                &format!("row-{index}"),
                &format!("{}. {}{star}", n("position"), show(&team["nickname"])),
                &format!("{} won, {} drawn, {} lost", n("won"), n("drawn"), n("lost")),
                &shared::picture(&team["shield"]["url"]),
                &[
                    moved,
                    show(&row["qualify"]["shortname"]),
                    format!("{} played", n("played")),
                    format!("{}:{} ({:+})", n("goals_for"), n("goals_against"), n("goals_for") - n("goals_against")),
                    format!("{} pts", n("points")),
                ],
                &actions,
            )
        })
        .collect();
    if rows.is_empty() {
        return Ok(shared::notice(state, view, &title, "LaLiga has no table for this season yet.", &common, Some(dropdown)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": common}), rows);
    Ok(shared::finish(state, view, &title, root))
}

/// Seasons, newest first. A choice goes back to the screen below.
fn seasons(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = (FIRST_SEASON..=this_season())
        .rev()
        .map(|year| {
            let pick = view.action("Show Season", "back-with", json!({"season": year, "week": 0}));
            shared::row(&format!("season-{year}"), &format!("Season {year}/{:02}", (year + 1) % 100), "", "", &[], &[pick])
        })
        .collect();
    shared::finish(state, view, "Choose Season", ui::node("List", json!({"searchBarPlaceholder": "Filter seasons"}), rows))
}

// ---- Matches ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Upcoming,
    Live,
    Finished,
    Off,
}

fn phase(status: &str) -> (Phase, String) {
    let lower = status.to_ascii_lowercase();
    match lower.as_str() {
        "fulltime" => (Phase::Finished, "Full time".into()),
        "halftime" => (Phase::Live, "Half-time".into()),
        "firsthalf" => (Phase::Live, "First half".into()),
        "secondhalf" => (Phase::Live, "Second half".into()),
        _ if lower.contains("half") || lower.contains("extra") || lower.contains("shoot") => (Phase::Live, "Live".into()),
        "canceled" | "cancelled" => (Phase::Off, "Cancelled".into()),
        "postponed" | "suspended" | "abandoned" => (Phase::Off, shared::capital(&lower)),
        _ => (Phase::Upcoming, String::new()),
    }
}

fn versus(game: &Value) -> String {
    let name = |side: &str| first(&[show(&game[side]["nickname"]), "To be decided".into()]);
    match (phase(ui::text(game, "status")).0, int(&game["home_score"]), int(&game["away_score"])) {
        (Phase::Live | Phase::Finished, Some(h), Some(a)) => format!("{} {h}–{a} {}", name("home_team"), name("away_team")),
        _ => format!("{} – {}", name("home_team"), name("away_team")),
    }
}

fn start(game: &Value) -> Option<DateTime<Utc>> {
    shared::utc(ui::text(game, "time")).or_else(|| shared::utc(ui::text(game, "date")))
}

fn match_row(view: &mut ui::View, game: &Value, prefix: &str, subtitle: &str, common: &[String]) -> Value {
    let slug = id(&game["slug"]);
    let (phase, label) = phase(ui::text(game, "status"));
    let mut actions = vec![];
    if !slug.is_empty() {
        actions.push(view.action("Show Match", "push", json!({"v": "match", "slug": slug})));
        actions.push(view.action("Open on LaLiga", "open", format!("{SITE}/match/{slug}")));
    }
    for side in ["home_team", "away_team"] {
        let (club, name) = (id(&game[side]["slug"]), show(&game[side]["nickname"]));
        if !club.is_empty() && !name.is_empty() {
            actions.push(view.action(&format!("Show {name}"), "push", json!({"v": "club", "slug": club})));
        }
    }
    actions.extend_from_slice(common);
    let icon = if phase == Phase::Live { "🔴".into() } else { shared::picture(&game["home_team"]["shield"]) };
    let when = start(game).map(shared::local_moment).unwrap_or_default();
    shared::row(&format!("{prefix}{slug}"), &versus(game), subtitle, &icon, &[label, when], &actions)
}

fn by_start(games: &mut [Value]) {
    games.sort_by_key(|game| start(game).map(|time| time.timestamp()).unwrap_or(i64::MAX));
}

const RESULT_KEYS: &[&str] = &["matches", "gameweek", "gameweekList", "season"];

fn result_path(league: &str, year: i64, week: i64) -> String {
    match week {
        0 => format!("{league}/results"),
        _ => format!("{league}/results/{}/gameweek-{week}", season_name(year)),
    }
}

async fn results(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (league, name) = league(screen);
    let (year, mut week) = (int(&screen["season"]).unwrap_or(0), int(&screen["week"]).unwrap_or(0));
    let current = year == 0 || year == this_season();
    if week == 0 && !current {
        week = 1;
    }
    let year = if year == 0 { this_season() } else { year };
    let data = page(&result_path(league, year, week), age(fresh), RESULT_KEYS).await?;
    let week = int(&data["gameweek"]["week"]).unwrap_or(week);
    let last = list(&data["gameweekList"]).iter().filter_map(|w| int(&w["week"])).max().unwrap_or(week);
    let mut view = ui::View::default();
    let dropdown = league_choice(&mut view, league);
    let mut common = vec![];
    if week < last {
        common.push(view.action("Next Matchday", "set", json!({"season": year, "week": week + 1})));
    }
    if week > 1 {
        common.push(view.action("Previous Matchday", "set", json!({"season": year, "week": week - 1})));
    }
    common.push(view.action("Choose Matchday", "push", json!({"v": "weeks", "comp": league, "season": year, "week": week})));
    common.push(view.action("Choose Season", "push", json!({"v": "seasons"})));
    common.push(view.action("Refresh", "refresh", Value::Null));
    let title = format!("{name} {}, Matchday {week}", season_name(year));
    let mut games = list(&data["matches"]).to_vec();
    if games.is_empty() {
        return Ok(shared::notice(state, view, &title, "LaLiga lists no matches for this matchday.", &common, Some(dropdown)));
    }
    by_start(&mut games);
    let rows = games.iter().take(40).map(|game| match_row(&mut view, game, "", &show(&game["venue"]), &common)).collect();
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter matches", "searchBarAccessory": dropdown, "actionIds": common}),
        vec![ui::section(&title, rows)],
    );
    Ok(shared::finish(state, view, &title, root))
}

async fn weeks(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (league, _) = league(screen);
    let year = int(&screen["season"]).unwrap_or_else(this_season);
    let week = int(&screen["week"]).unwrap_or(1);
    let data = page(&result_path(league, year, week), age(fresh), RESULT_KEYS).await?;
    let mut view = ui::View::default();
    let rows: Vec<Value> = list(&data["gameweekList"])
        .iter()
        .take(100)
        .filter_map(|entry| {
            let number = int(&entry["week"])?;
            let pick = view.action("Show Matchday", "back-with", json!({"season": year, "week": number}));
            let when = shared::utc(ui::text(entry, "date")).map(|t| shared::day(t.date_naive(), shared::today())).unwrap_or_default();
            let here = if number == week { "Shown now".into() } else { String::new() };
            Some(shared::row(&format!("week-{number}"), &format!("Matchday {number}"), "", "", &[here, when], &[pick]))
        })
        .collect();
    if rows.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        return Ok(shared::notice(state, view, "Choose Matchday", "LaLiga lists no matchdays for this season.", &[refresh], None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter matchdays"}), rows);
    Ok(shared::finish(state, view, "Choose Matchday", root))
}

// ---- One match ----

const MATCH_KEYS: &[&str] = &["match", "events", "data"];

fn person(value: &Value) -> String {
    first(&[show(&value["nickname"]), show(&value["name"])])
}

/// One line of the timeline.
fn event(event: &Value, home: &str, names: (&str, &str)) -> Option<String> {
    let who = person(&event["lineup"]["person"]);
    let side = if show(&event["lineup"]["team"]["id"]) == home { names.0 } else { names.1 };
    let minute = first(&[show(&event["clock"]), show(&event["time"])]);
    let kind = &event["match_event_kind"];
    let detail = show(&kind["name"]);
    let text = match ui::text(kind, "collection") {
        "goal" => {
            let assist = first(&[person(&event["assist"]["person"]), person(&event["assist"]["lineup"]["person"])]);
            let assist = if assist.is_empty() { assist } else { format!(", assist by {assist}") };
            let how = if detail.eq_ignore_ascii_case("goal") { String::new() } else { format!(", {}", detail.to_lowercase()) };
            format!("⚽ {who}{how}{assist}, {side}")
        }
        "booking" if detail.to_lowercase().contains("red") || detail.to_lowercase().contains("second") => format!("🟥 {who}, {side}"),
        "booking" => format!("🟨 {who}, {side}"),
        "substitution" => format!("🔁 {who} for {}, {side}", person(&event["lineup_off"]["person"])),
        "var" => format!("VAR: {}, {who}, {side}", detail.to_lowercase()),
        _ => return None,
    };
    (!who.is_empty()).then(|| format!("- **{}'** {}", ui::escape_markdown(&minute), ui::escape_markdown(&text)))
}

const NUMBERS: [(&str, &str); 10] = [
    ("possession_percentage", "Possession %"),
    ("total_scoring_att", "Shots"),
    ("ontarget_scoring_att", "Shots on target"),
    ("won_corners", "Corners"),
    ("total_pass", "Passes"),
    ("accurate_pass", "Accurate passes"),
    ("fk_foul_lost", "Fouls"),
    ("total_offside", "Offsides"),
    ("saves", "Saves"),
    ("total_yel_card", "Yellow cards"),
];

/// The service leaves out what is zero.
fn numbers(stats: &Value) -> Vec<String> {
    let value = |side: &str, key: &str| first(&[show(&stats[side][key]), "0".into()]);
    NUMBERS
        .iter()
        .filter(|(key, _)| !stats["home"][*key].is_null() || !stats["away"][*key].is_null())
        .map(|(key, title)| format!("- {title}: {} – {}", value("home", key), value("away", key)))
        .collect()
}

fn lineup(name: &str, formation: &str, team: &Value) -> String {
    let player = |entry: &Value| {
        let captain = if entry["captain"] == true { " (C)" } else { "" };
        ui::escape_markdown(format!("{} {}{captain}", show(&entry["shirt_number"]), person(&entry["person"])).trim())
    };
    let starters: Vec<String> = list(&team["starts"]).iter().take(11).map(|p| format!("- {}", player(p))).collect();
    if starters.is_empty() {
        return String::new();
    }
    let shape: Vec<String> = formation.chars().map(String::from).collect();
    let shape = if shape.is_empty() { String::new() } else { format!(" ({})", shape.join("-")) };
    let mut out = format!("### {}\n\n{}\n", ui::escape_markdown(&format!("{name}{shape}")), starters.join("\n"));
    let bench: Vec<String> = list(&team["subs"]).iter().take(25).map(player).collect();
    if !bench.is_empty() {
        out.push_str(&format!("\n**Bench:** {}\n", bench.join("; ")));
    }
    let coach = person(&team["manager"][0]["person"]);
    if !coach.is_empty() {
        out.push_str(&format!("\n**Coach:** {}\n", ui::escape_markdown(&coach)));
    }
    out + "\n"
}

async fn match_view(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let slug = id(&screen["slug"]);
    let data = page(&format!("match/{slug}"), age(fresh), MATCH_KEYS).await?;
    let game = &data["match"];
    if show(&game["slug"]).is_empty() {
        return Err("LaLiga has no page for this match".into());
    }
    let name = versus(game);
    let (home, away) = (show(&game["home_team"]["nickname"]), show(&game["away_team"]["nickname"]));
    let (state_of, label) = phase(ui::text(game, "status"));
    let when = start(game).map(shared::local_moment).unwrap_or_default();
    let headline = if state_of == Phase::Upcoming { format!("Kick-off: {when}") } else { label.clone() };
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&headline));
    let own = show(&game["home_team"]["id"]);
    let events: Vec<String> = list(&data["events"]).iter().filter_map(|e| event(e, &own, (&home, &away))).take(80).collect();
    let extra = &data["data"];
    let line_ups = lineup(&home, &show(&game["home_formation"]), &extra["lineups"]["home"])
        + &lineup(&away, &show(&game["away_formation"]), &extra["lineups"]["away"]);
    for (title, text) in [("Events", events.join("\n")), ("Numbers", numbers(&extra["stats"]).join("\n")), ("Line-ups", line_ups)] {
        if !text.is_empty() {
            markdown.push_str(&format!("\n## {title}\n\n{text}\n"));
        }
    }
    let mut view = ui::View::default();
    let mut actions = vec![];
    if !list(&extra["comments"]).is_empty() {
        actions.push(view.action("Show Commentary", "push", json!({"v": "comments", "slug": slug})));
    }
    actions.push(view.action("Open on LaLiga", "open", format!("{SITE}/match/{slug}")));
    for (side, name) in [("home_team", &home), ("away_team", &away)] {
        let club = id(&game[side]["slug"]);
        if !club.is_empty() {
            actions.push(view.action(&format!("Show {name}"), "push", json!({"v": "club", "slug": club})));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let referee = list(&game["persons_role"]).iter().find(|entry| int(&entry["role"]["id"]) == Some(5));
    let rows = shared::labels(
        "Detail",
        &[
            ("Status", first(&[label, "Not started".into()])),
            ("Kick-off", when),
            ("Competition", first(&[show(&game["competition"]["name"]), show(&game["subscription"]["name"])])),
            ("Round", show(&game["gameweek"]["name"])),
            ("Stadium", show(&game["venue"]["name"])),
            ("Referee", referee.map(|entry| show(&entry["person"]["name"])).unwrap_or_default()),
        ],
    );
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

async fn comments(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let slug = id(&screen["slug"]);
    let data = page(&format!("match/{slug}"), age(fresh), MATCH_KEYS).await?;
    let mut view = ui::View::default();
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let mut lines = vec![];
    for entry in list(&data["data"]["comments"]).iter().take(200) {
        let minute = int(&entry["time"]).filter(|n| *n > 0).map(|n| format!("**{n}'** ")).unwrap_or_default();
        lines.push(format!("{minute}{}\n", ui::escape_markdown(&show(&entry["content"]))));
    }
    let title = format!("Commentary: {}", versus(&data["match"]));
    if lines.is_empty() {
        return Ok(shared::notice(state, view, &title, "LaLiga has no commentary for this match.", &common, None));
    }
    Ok(shared::finish(state, view, &title, shared::detail(&lines.join("\n"), &common, vec![])))
}

// ---- Clubs ----

async fn clubs(state: &mut Value, screen: &Value, club: &str, fresh: bool) -> Result<Value, String> {
    let (league, name) = league(screen);
    let data = page(&format!("{league}/clubs"), age(fresh), &["teams"]).await?;
    let mut view = ui::View::default();
    let dropdown = league_choice(&mut view, league);
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let (mut own, mut others) = (vec![], vec![]);
    for team in list(&data["teams"]).iter().take(100) {
        let slug = id(&team["slug"]);
        if slug.is_empty() {
            continue;
        }
        let nickname = show(&team["nickname"]);
        let mut actions = vec![
            view.action("Show Club", "push", json!({"v": "club", "slug": slug})),
            view.action("Show Matches", "push", json!({"v": "fixtures", "slug": slug, "name": nickname})),
            view.action("Show Squad", "push", json!({"v": "squad", "slug": slug, "name": nickname})),
            view.action("Open on LaLiga", "open", format!("{SITE}/clubs/{slug}")),
        ];
        actions.extend_from_slice(&common);
        let icon = shared::picture(&team["shield"]["url"]);
        let row = shared::row(&slug, &nickname, &show(&team["venue"]["name"]), &icon, &[show(&team["shortname"])], &actions);
        let row = shared::keywords(row, &[show(&team["name"])]);
        if slug == club { own.push(row) } else { others.push(row) }
    }
    if own.is_empty() && others.is_empty() {
        return Ok(shared::notice(state, view, "Clubs", "LaLiga lists no clubs here right now.", &common, Some(dropdown)));
    }
    let sections = [("Your Club", own), (name, others)];
    let sections = sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": common}), sections);
    Ok(shared::finish(state, view, "Clubs", root))
}

async fn club_view(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let slug = id(&screen["slug"]);
    let data = page(&format!("clubs/{slug}"), age(fresh), &["club", "faqsData"]).await?;
    let (club, now) = (&data["club"], &data["faqsData"]);
    let name = show(&club["nickname"]);
    if name.is_empty() {
        return Err("LaLiga has no page for this club".into());
    }
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&show(&club["name"])));
    let scorer = match (show(&now["player_scorer"]), int(&now["player_goals"])) {
        (player, Some(goals)) if !player.is_empty() => format!("{player}, {}", shared::count(goals.max(0) as usize, "goal")),
        (player, _) => player,
    };
    let facts = [
        ("Place", show(&now["position"])),
        ("Last result", show(&now["last_result"])),
        ("Next match", show(&now["next_match"])),
        ("Top scorer", scorer),
        ("Goals", show(&now["team_goals"])),
    ];
    let facts: Vec<String> =
        facts.iter().filter(|(_, text)| !text.is_empty()).map(|(title, text)| format!("- {title}: {}", ui::escape_markdown(text))).collect();
    if !facts.is_empty() {
        let season = first(&[show(&now["season"]), "This season".into()]);
        markdown.push_str(&format!("\n## {}\n\n{}\n", ui::escape_markdown(&season), facts.join("\n")));
    }
    let ground = shared::picture(&club["venue"]["image"]["url"]);
    if !ground.is_empty() {
        markdown.push_str(&format!("\n![Stadium]({ground})\n"));
    }
    let mut view = ui::View::default();
    let mut actions = vec![
        view.action("Show Matches", "push", json!({"v": "fixtures", "slug": slug, "name": name})),
        view.action("Show Squad", "push", json!({"v": "squad", "slug": slug, "name": name})),
        view.action("Open on LaLiga", "open", format!("{SITE}/clubs/{slug}")),
    ];
    let site = show(&club["web"]);
    if web::safe_link(&site).is_some() {
        actions.push(view.action("Open Club Website", "open", site.clone()));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let founded = shared::utc(ui::text(club, "foundation")).map(|t| t.format("%-d %b %Y").to_string()).unwrap_or_default();
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Founded", founded),
            ("Stadium", show(&club["venue"]["name"])),
            ("Address", show(&club["address"])),
            ("Phone", show(&club["phone"])),
            ("Email", show(&club["mail"])),
        ],
    );
    let handle = show(&club["twitter"]);
    let handle = handle.trim_start_matches('@');
    let profile = if id(&json!(handle)).is_empty() { String::new() } else { format!("https://x.com/{handle}") };
    for (title, target) in [("Website", site), ("X", profile), ("Facebook", show(&club["facebook"])), ("Instagram", show(&club["instagram"]))] {
        rows.extend(shared::link("Detail", title, "Open", &target));
    }
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

async fn club_pages(slug: &str, max_age: Duration) -> Result<Vec<Value>, String> {
    let (past, coming) = (format!("clubs/{slug}/results"), format!("clubs/{slug}/next-matches"));
    let (past, coming) = tokio::join!(page(&past, max_age, &["matches"]), page(&coming, max_age, &["matches"]));
    let mut games = list(&past?["matches"]).to_vec();
    games.extend_from_slice(list(&coming?["matches"]));
    Ok(games)
}

async fn fixtures(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (slug, name) = (id(&screen["slug"]), show(&screen["name"]));
    let mut games = club_pages(&slug, age(fresh)).await?;
    by_start(&mut games);
    let mut view = ui::View::default();
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let (mut live, mut coming, mut past) = (vec![], vec![], vec![]);
    for game in games.iter().take(150) {
        let note = shared::joined(&[show(&game["competition"]["name"]), show(&game["week"])], ", ");
        let row = match_row(&mut view, game, "", &note, &common);
        match phase(ui::text(game, "status")).0 {
            Phase::Live => live.push(row),
            Phase::Finished => past.push(row),
            _ => coming.push(row),
        }
    }
    past.reverse();
    let title = format!("Matches of {name}");
    let sections: Vec<Value> = [("Live", live), ("Upcoming", coming), ("Results", past)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(title, rows)| ui::section(title, rows))
        .collect();
    if sections.is_empty() {
        return Ok(shared::notice(state, view, &title, "LaLiga lists no matches for this club.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter matches", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root))
}

/// The people of a club, by position, from the data service.
fn squad_rows(view: &mut ui::View, members: &Value, common: &[String]) -> Vec<Value> {
    let mut groups: Vec<(i64, String, Vec<Value>)> = vec![];
    for (index, member) in list(members).iter().take(100).enumerate() {
        let who = &member["person"];
        let slug = id(&who["slug"]);
        let mut actions = vec![];
        if !slug.is_empty() {
            actions.push(view.action("Show Player", "push", json!({"v": "player", "slug": slug})));
            actions.push(view.action("Open on LaLiga", "open", format!("{SITE}/player/{slug}")));
        }
        actions.extend_from_slice(common);
        let photo = shared::picture(&member["photos"]["001"]["128x139"]);
        let number = int(&member["shirt_number"]).map(|n| n.to_string()).unwrap_or_default();
        let row = shared::row(&format!("p{index}"), &show(&who["name"]), &show(&who["country"]["id"]), &photo, &[number], &actions);
        let position = first(&[show(&member["position"]["name"]), "Staff".into()]);
        match groups.iter_mut().find(|(_, title, _)| *title == position) {
            Some((_, _, rows)) => rows.push(row),
            None => groups.push((int(&member["position"]["id"]).unwrap_or(99), position, vec![row])),
        }
    }
    groups.sort_by_key(|(order, _, _)| *order);
    groups.into_iter().map(|(_, title, rows)| ui::section(&title, rows)).collect()
}

/// Without a key: the players of the club's last match.
async fn last_lineup(slug: &str, max_age: Duration) -> Result<(String, Vec<(String, Value)>), String> {
    let data = page(&format!("clubs/{slug}/results"), max_age, &["matches"]).await?;
    let mut games: Vec<Value> =
        list(&data["matches"]).iter().filter(|game| phase(ui::text(game, "status")).0 == Phase::Finished).cloned().collect();
    by_start(&mut games);
    let Some(game) = games.last() else { return Ok((String::new(), vec![])) };
    let side = if id(&game["home_team"]["slug"]) == slug { "home" } else { "away" };
    let page = page(&format!("match/{}", id(&game["slug"])), max_age, MATCH_KEYS).await?;
    let team = &page["data"]["lineups"][side];
    let parts = [("Started", "starts"), ("On the bench", "subs"), ("Coach", "manager")];
    Ok((versus(game), parts.iter().map(|(title, key)| ((*title).to_owned(), team[*key].clone())).collect()))
}

async fn squad(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let (slug, name) = (id(&screen["slug"]), show(&screen["name"]));
    let year = this_season().to_string();
    let query = [("limit", "50"), ("offset", "0"), ("orderField", "id"), ("orderType", "DESC"), ("seasonYear", year.as_str())];
    let answer = api(key, &format!("teams/{slug}/squad-manager"), &query, age(fresh)).await;
    let mut view = ui::View::default();
    let mut common = vec![
        view.action("Open Squad on LaLiga", "open", format!("{SITE}/clubs/{slug}/squad")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let title = format!("Squad of {name}");
    let sections = match answer {
        Ok(data) => squad_rows(&mut view, &data["squads"], &common),
        Err(reason) if reason == NO_KEY => {
            common.insert(0, view.action("Open Settings", "settings", Value::Null));
            let (game, groups) = last_lineup(&slug, age(fresh)).await?;
            let note = shared::row("key", "The full squad needs a working LaLiga API key", "Change the key in the settings", "🔑", &[], &common);
            let mut sections = vec![ui::section(&if game.is_empty() { name.clone() } else { format!("Players in {game}") }, vec![note])];
            let plain = &common[1..];
            for (title, players) in groups {
                let rows: Vec<Value> = list(&players)
                    .iter()
                    .take(40)
                    .enumerate()
                    .map(|(index, entry)| {
                        let photo = shared::picture(&entry["photos"]["003"]["128x128"]);
                        shared::row(&format!("{title}-{index}"), &show(&entry["person"]["name"]), "", &photo, &[show(&entry["shirt_number"])], plain)
                    })
                    .collect();
                if !rows.is_empty() {
                    sections.push(ui::section(&title, rows));
                }
            }
            sections
        }
        Err(reason) => return Err(reason),
    };
    if sections.is_empty() {
        return Ok(shared::notice(state, view, &title, "LaLiga lists no squad for this club.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter players", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root))
}

async fn player(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let slug = id(&screen["slug"]);
    let data = page(&format!("player/{slug}"), age(fresh), &["player"]).await?;
    let player = &data["player"];
    let name = show(&player["name"]);
    if name.is_empty() {
        return Err("LaLiga has no page for this player".into());
    }
    let role = &player["squads"][0];
    let photo = shared::picture(&role["photos"]["001"]["512x556"]);
    let mut markdown = format!("# {}\n", ui::escape_markdown(&name));
    if !photo.is_empty() {
        markdown.push_str(&format!("\n![Portrait]({photo})\n"));
    }
    let mut view = ui::View::default();
    let actions = [view.action("Open on LaLiga", "open", format!("{SITE}/player/{slug}")), view.action("Refresh", "refresh", Value::Null)];
    let unit = |key: &str, unit: &str| int(&player[key]).filter(|n| *n > 0).map(|n| format!("{n} {unit}")).unwrap_or_default();
    let rows = shared::labels(
        "Detail",
        &[
            ("Club", show(&role["team"]["nickname"])),
            ("Position", show(&role["position"]["name"])),
            ("Shirt number", show(&role["shirt_number"])),
            ("Country", show(&player["country"]["id"])),
            ("Born", shared::utc(ui::text(player, "date_of_birth")).map(|t| t.format("%-d %b %Y").to_string()).unwrap_or_default()),
            ("Place of birth", show(&player["place_of_birth"])),
            ("Height", unit("height", "cm")),
            ("Weight", unit("weight", "kg")),
        ],
    );
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

// ---- Cups ----

/// Matches of a cup from the pages of the LaLiga clubs in it, and the names of those clubs.
async fn cup_from_clubs(cup: &str, teams: &Value, club: &str, max_age: Duration) -> Result<(Vec<Value>, Vec<String>), String> {
    let league = page("laliga-easports/clubs", max_age, &["teams"]).await?;
    let mut ours: Vec<(String, String)> = list(&league["teams"])
        .iter()
        .map(|team| (id(&team["slug"]), show(&team["nickname"])))
        .filter(|(slug, _)| !slug.is_empty() && list(teams).iter().any(|team| id(&team["slug"]) == *slug))
        .collect();
    ours.sort_by_key(|(slug, _)| slug != club);
    ours.truncate(CUP_CLUBS);
    let mut games: Vec<Value> = vec![];
    // Two pages for each club.
    for some in ours.chunks(AT_ONCE / 2) {
        let running: Vec<_> =
            some.iter().cloned().map(|(slug, _)| tokio::spawn(async move { club_pages(&slug, max_age).await })).collect();
        for task in running {
            for game in task.await.map_err(|_| "LaLiga's page could not be read")?? {
                if game["competition"]["slug"] == cup && !games.iter().any(|known| known["slug"] == game["slug"]) {
                    games.push(game);
                }
            }
        }
    }
    Ok((games, ours.into_iter().map(|(_, name)| name).collect()))
}

async fn cups(state: &mut Value, screen: &Value, key: &str, club: &str, fresh: bool) -> Result<Value, String> {
    let wanted = ui::text(screen, "comp");
    let (cup, name) = CUPS.iter().find(|(key, _)| *key == wanted).unwrap_or(&CUPS[0]);
    let data = page(&format!("other-competitions/{cup}"), age(fresh), &["subscription"]).await?;
    let about = &data["subscription"];
    let weeks: Vec<(i64, String)> = list(&about["rounds"])
        .iter()
        .flat_map(|round| list(&round["gameweeks"]))
        .filter_map(|week| Some((int(&week["week"])?, show(&week["name"]))))
        .collect();
    let week = int(&screen["week"]).filter(|week| *week > 0).or_else(|| int(&about["current_gameweek"]["week"])).unwrap_or(1);
    let number = week.to_string();
    let query = [("subscriptionSlug", ui::text(about, "slug")), ("week", &number), ("limit", "50"), ("orderField", "date"), ("orderType", "asc")];
    let answer = api(key, "matches", &query, age(fresh)).await;

    let mut view = ui::View::default();
    let action = view.callback("set", json!({"$key": "comp", "$save": "cup", "week": 0}));
    let options = CUPS.iter().map(|(key, title)| ui::node("List.Dropdown.Item", json!({"value": key, "title": title}), vec![])).collect();
    let dropdown = ui::node("List.Dropdown", json!({"tooltip": "Competition", "value": cup, "actionId": action}), options);
    let mut common = vec![];
    let (mut sections, mut title) = (vec![], (*name).to_owned());
    match answer {
        Ok(answer) => {
            if weeks.iter().any(|(other, _)| *other == week + 1) {
                common.push(view.action("Next Matchday", "set", json!({"week": week + 1})));
            }
            if week > 1 {
                common.push(view.action("Previous Matchday", "set", json!({"week": week - 1})));
            }
            common.push(view.action("Refresh", "refresh", Value::Null));
            title = format!("{name}, Matchday {week}");
            let mut games: Vec<Value> = list(&answer["matches"]).iter().map(slim_match).collect();
            by_start(&mut games);
            let rows: Vec<Value> = games.iter().take(100).map(|game| match_row(&mut view, game, "", &show(&game["venue"]), &common)).collect();
            if !rows.is_empty() {
                sections.push(ui::section(&title, rows));
            }
        }
        Err(reason) if reason == NO_KEY => {
            common.push(view.action("Refresh", "refresh", Value::Null));
            let (mut games, clubs) = cup_from_clubs(cup, &about["teams"], club, age(fresh)).await?;
            by_start(&mut games);
            let (mut live, mut coming, mut past) = (vec![], vec![], vec![]);
            for game in games.iter().take(100) {
                let row = match_row(&mut view, game, "", &show(&game["week"]), &common);
                match phase(ui::text(game, "status")).0 {
                    Phase::Live => live.push(row),
                    Phase::Finished => past.push(row),
                    _ => coming.push(row),
                }
            }
            past.reverse();
            for (title, rows) in [("Live", live), ("Upcoming", coming), ("Results", past)] {
                if !rows.is_empty() {
                    sections.push(ui::section(title, rows));
                }
            }
            if !clubs.is_empty() {
                let mut actions = vec![view.action("Open Settings", "settings", Value::Null)];
                actions.extend_from_slice(&common);
                let text = format!("Only matches of {}", clubs.join(", "));
                let row = shared::row("key", &text, "All matches need a working LaLiga API key", "🔑", &[], &actions);
                sections.push(ui::section("Not complete", vec![row]));
            }
        }
        Err(reason) => return Err(reason),
    }
    if sections.is_empty() {
        let text = "No matches to show. No club of LALIGA EA SPORTS takes part, or the dates are not known yet.";
        return Ok(shared::notice(state, view, &title, text, &common, Some(dropdown)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter matches", "searchBarAccessory": dropdown, "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root))
}

// ---- Command ----

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let last = |name: &'static str| shared::remembered(ctx, name);
    let root = match command {
        "standing" => json!({"v": "table", "comp": last("league").await, "season": 0}),
        "result" => json!({"v": "results", "comp": last("league").await, "season": 0, "week": 0}),
        "other" => json!({"v": "cups", "comp": last("cup").await, "week": 0}),
        "club" => json!({"v": "clubs", "comp": last("league").await}),
        _ => return Err("Unknown command".into()),
    };
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(verb, data) => {
            if verb == "back-with" {
                shared::pop(state);
                shared::change_top(state, &data);
            }
            (false, false)
        }
    };
    let preferences = &payload["preferences"];
    let (key, club) = (ui::text(preferences, "apikey"), ui::text(preferences, "club"));
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "results" => results(state, &screen, fresh).await,
        "weeks" => weeks(state, &screen, fresh).await,
        "seasons" => Ok(seasons(state)),
        "match" => match_view(state, &screen, fresh).await,
        "comments" => comments(state, &screen, fresh).await,
        "clubs" => clubs(state, &screen, club, fresh).await,
        "club" => club_view(state, &screen, fresh).await,
        "fixtures" => fixtures(state, &screen, fresh).await,
        "squad" => squad(state, &screen, key, fresh).await,
        "player" => player(state, &screen, fresh).await,
        "cups" => cups(state, &screen, key, club, fresh).await,
        _ => table(state, &screen, key, club, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, auto, "Could not load LaLiga", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seasons_have_the_names_of_their_time() {
        assert_eq!((season_name(2026), season_name(1999), season_name(2008)), ("2026-27".into(), "1999-00".into(), "2008-09".into()));
        assert_eq!(subscription("laliga-easports", 2024), "laliga-easports-2024");
        assert_eq!(subscription("laliga-easports", 2022), "laliga-santander-2022");
        assert_eq!(subscription("laliga-hypermotion", 2015), "laliga-smartbank-2015");
        assert_eq!(subscription("futbol-femenino", 2026), "primera-division-femenina-2026");
        assert_eq!(result_path("laliga-easports", 2020, 10), "laliga-easports/results/2020-21/gameweek-10");
        assert_eq!(result_path("laliga-easports", 2026, 0), "laliga-easports/results");
    }

    #[test]
    fn a_score_is_shown_once_there_is_one() {
        let game = |status: &str| {
            json!({"status": status, "home_score": 0, "away_score": 2,
                "home_team": {"nickname": "Málaga"}, "away_team": {"nickname": "Кайрат ⚽"}})
        };
        assert_eq!(versus(&game("FullTime")), "Málaga 0–2 Кайрат ⚽");
        assert_eq!(versus(&game("SecondHalf")), "Málaga 0–2 Кайрат ⚽");
        assert_eq!(versus(&game("PreMatch")), "Málaga – Кайрат ⚽");
        assert_eq!(versus(&json!({})), "To be decided – To be decided");
        assert_eq!(phase("Postponed"), (Phase::Off, "Postponed".into()));
        assert_eq!(phase("FirstHalf").0, Phase::Live);
    }

    #[test]
    fn events_become_lines() {
        let line = |collection: &str, name: &str, team: i64| {
            let value = json!({"clock": 44, "match_event_kind": {"collection": collection, "name": name},
                "lineup": {"team": {"id": team}, "person": {"nickname": "Ni_ño"}}, "lineup_off": {"person": {"nickname": "Old"}}});
            event(&value, "1", ("Home", "Away"))
        };
        assert_eq!(line("goal", "Goal", 1).as_deref(), Some("- **44'** ⚽ Ni\\_ño, Home"));
        assert_eq!(line("goal", "Penalty", 2).as_deref(), Some("- **44'** ⚽ Ni\\_ño, penalty, Away"));
        assert_eq!(line("booking", "Yellow", 2).as_deref(), Some("- **44'** 🟨 Ni\\_ño, Away"));
        assert_eq!(line("booking", "Red", 2).as_deref(), Some("- **44'** 🟥 Ni\\_ño, Away"));
        assert_eq!(line("substitution", "Tactical", 1).as_deref(), Some("- **44'** 🔁 Ni\\_ño for Old, Home"));
        assert_eq!(line("weather", "Rain", 1), None);
        assert_eq!(event(&Value::Null, "1", ("a", "b")), None);
    }

    #[test]
    fn missing_numbers_are_zero_and_unknown_ones_are_left_out() {
        let stats = json!({"home": {"saves": 2}, "away": {"total_pass": 385}});
        assert_eq!(numbers(&stats), ["- Passes: 0 – 385", "- Saves: 2 – 0"]);
        assert!(numbers(&Value::Null).is_empty());
    }

    #[test]
    fn line_ups_name_everybody() {
        let team = json!({"starts": [{"shirt_number": 1, "captain": true, "person": {"nickname": "Sivera"}}],
            "subs": [{"shirt_number": 12, "person": {"name": "Novoa"}}], "manager": [{"person": {"nickname": "Coach"}}]});
        let text = lineup("Alavés", "532", &team);
        assert!(text.contains("### Alavés \\(5\\-3\\-2\\)") && text.contains("- 1 Sivera \\(C\\)"), "{text}");
        assert!(text.contains("**Bench:** 12 Novoa") && text.contains("**Coach:** Coach"), "{text}");
        assert_eq!(lineup("x", "", &Value::Null), "");
    }
}
