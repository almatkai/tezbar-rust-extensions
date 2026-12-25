//! NBA and WNBA: the schedule, scores, standings, line-ups, plays and news, from ESPN's public feeds.
use crate::shared::{self, menu, Step, PANEL};
use chrono::{DateTime, Days, Utc};
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::BTreeSet, sync::Arc};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const API: &str = "https://site.api.espn.com/apis/site/v2/sports/basketball";
const TABLES: &str = "https://site.web.api.espn.com/apis/v2/sports/basketball";
const PAGES: &str = "https://cdn.espn.com/core";
const LEAGUES: [(&str, &str); 2] = [("nba", "NBA"), ("wnba", "WNBA")];
const CHOICES: [(&str, &str); 6] = [
    ("nba_eastern", "NBA Eastern Conference"),
    ("nba_western", "NBA Western Conference"),
    ("nba_league", "NBA League"),
    ("wnba_eastern", "WNBA Eastern Conference"),
    ("wnba_western", "WNBA Western Conference"),
    ("wnba_league", "WNBA League"),
];

fn known(choices: &[(&'static str, &'static str)], value: &str) -> &'static str {
    choices.iter().find(|(name, _)| *name == value).or(choices.first()).map_or("", |(name, _)| name)
}

fn league_name(league: &str) -> &'static str {
    if league == "wnba" { "WNBA" } else { "NBA" }
}

/// Loads a feed and checks that it has the part the screen needs.
async fn feed(url: String, needs: &'static str, fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(&url, shared::age(fresh), async {
        let request = web::Request::get(&url).limit(12 * 1024 * 1024);
        let data = shared::send("ESPN", request).await?.json()?;
        match data.pointer(needs) {
            Some(Value::Array(_) | Value::Object(_)) => Ok(data),
            _ => Err("ESPN's feed has changed and cannot be read".into()),
        }
    })
    .await
}

fn page_url(league: &str, name: &str, key: &str, value: &str) -> String {
    let query = [(key, value), ("xhr", "1"), ("render", "false"), ("device", "desktop"), ("userab", "18")];
    shared::address(&format!("{PAGES}/{league}/{name}"), &query)
}

// ---- Games ----

/// The day of today in UTC and the days before it, the way ESPN writes them.
fn score_days(today: DateTime<Utc>, days: &str) -> Vec<String> {
    let days = days.trim().parse::<f64>().ok().filter(|days| days.is_finite()).unwrap_or(0.0).clamp(0.0, 30.0) as u64;
    (0..=days)
        .filter_map(|back| today.date_naive().checked_sub_days(Days::new(back)))
        .map(|day| day.format("%Y%m%d").to_string())
        .collect()
}

/// All games of the last days, and a sentence about the days that could not be loaded.
async fn scores(league: &'static str, days: &str, fresh: bool) -> Result<(Vec<Value>, String), String> {
    let days = score_days(Utc::now(), days);
    let (mut games, mut missing, mut reason) = (vec![], vec![], String::new());
    for batch in days.chunks(5) {
        let tasks: Vec<_> = batch
            .iter()
            .map(|day| {
                let query = [("region", "us"), ("lang", "en"), ("contentorigin", "espn"), ("dates", day.as_str())];
                let url = shared::address(&format!("{API}/{league}/scoreboard"), &query);
                (day, tokio::spawn(feed(url, "/events", fresh)))
            })
            .collect();
        for (day, task) in tasks {
            match task.await.unwrap_or_else(|_| Err("Loading was interrupted".into())) {
                Ok(data) => games.extend(shared::list(&data["events"]).iter().cloned()),
                Err(why) => {
                    missing.push(format!("{}-{}", day.get(4..6).unwrap_or(""), day.get(6..).unwrap_or("")));
                    reason = why;
                }
            }
        }
    }
    if missing.len() == days.len() {
        return Err(reason);
    }
    let note = if missing.is_empty() { String::new() } else { format!("No scores for {}: {reason}", missing.join(", ")) };
    Ok((games, note))
}

fn scheduled(data: &Value) -> Vec<Value> {
    let days = data.pointer("/content/schedule").and_then(Value::as_object);
    days.into_iter().flat_map(|days| days.values()).flat_map(|day| shared::list(&day["games"])).cloned().collect()
}

/// The home or away team of a game. The order in the feed is not fixed.
fn side<'a>(game: &'a Value, which: &str) -> &'a Value {
    let teams = shared::list(&game["competitions"][0]["competitors"]);
    teams.iter().find(|team| team["homeAway"] == which).unwrap_or(&Value::Null)
}

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Coming,
    Live,
    Final,
    /// Postponed or cancelled.
    Off,
}

fn status(game: &Value) -> &Value {
    &game["competitions"][0]["status"]
}

fn phase(game: &Value) -> Phase {
    let kind = &status(game)["type"];
    match (kind["completed"] == true, ui::text(kind, "state")) {
        (true, _) => Phase::Final,
        (_, "in") => Phase::Live,
        (_, "post") => Phase::Off,
        _ => Phase::Coming,
    }
}

fn points(game: &Value) -> String {
    let part = |which| {
        let team = side(game, which);
        (shared::show(&team["team"]["abbreviation"]), shared::show(&team["score"]))
    };
    let ((away, left), (home, right)) = (part("away"), part("home"));
    format!("{away} {left} - {right} {home}").trim().to_owned()
}

/// "Q3", "OT", "2OT".
fn period_name(number: i64) -> String {
    match number {
        ..=0 => String::new(),
        1..=4 => format!("Q{number}"),
        5 => "OT".into(),
        _ => format!("{}OT", number - 4),
    }
}

fn game_notes(game: &Value) -> Vec<Value> {
    let icon = |name: &str, colour: &str| json!({"icon": {"source": name, "tintColor": colour}});
    match phase(game) {
        Phase::Coming => vec![json!({"text": shared::local(&game["date"], "%H:%M")}), icon("Calendar", "SecondaryText")],
        Phase::Live => {
            let period = period_name(shared::int(&status(game)["period"]).unwrap_or(0));
            vec![json!({"text": format!("{period}: {}", points(game)).trim_start_matches(": ")}), icon("\u{25cf}", "green")]
        }
        Phase::Final => vec![json!({"text": points(game)}), icon("Checkmark", "green")],
        Phase::Off => vec![json!({"text": shared::show(&status(game)["type"]["description"])})],
    }
}

/// The points of every period as a table.
fn line_score(game: &Value) -> String {
    let (away, home) = (side(game, "away"), side(game, "home"));
    let parts = |team: &Value| -> Vec<String> {
        let cell = |score: &Value| [&score["displayValue"], &score["value"]].into_iter().map(shared::show).find(|text| !text.is_empty());
        shared::list(&team["linescores"]).iter().take(12).map(|score| cell(score).unwrap_or_default()).collect()
    };
    let (left, right) = (parts(away), parts(home));
    let count = left.len().max(right.len()).max(4);
    let row = |team: &Value, scores: &[String]| {
        let cells: Vec<String> =
            (0..count).map(|at| ui::escape_markdown(scores.get(at).map_or("", String::as_str))).collect();
        let name = ui::escape_markdown(&shared::show(&team["team"]["abbreviation"]));
        format!("| {name} | {} | {} |\n", cells.join(" | "), ui::escape_markdown(&shared::show(&team["score"])))
    };
    let heads: Vec<String> = (1..=count).map(|number| period_name(number as i64)).collect();
    format!(
        "| | {} | T |\n| --- | {} | --- |\n{}{}",
        heads.join(" | "),
        vec!["---"; count].join(" | "),
        row(away, &left),
        row(home, &right)
    )
}

fn game_facts(game: &Value) -> Vec<Value> {
    let about = &game["competitions"][0];
    let venue = &about["venue"];
    let place = [&venue["address"]["city"], &venue["address"]["state"]].map(shared::show).join(", ");
    let mut facts = shared::labels(
        PANEL,
        &[
            ("Time", shared::local(&game["date"], "%A, %-d %B, %H:%M")),
            ("Status", shared::show(&status(game)["type"]["description"])),
            ("Venue", shared::show(&venue["fullName"])),
            ("Place", place.trim_matches([',', ' ']).to_owned()),
            ("Broadcast", shared::show(&about["broadcast"])),
        ],
    );
    if phase(game) == Phase::Coming {
        let tickets = &about["tickets"][0];
        let href = ui::text(&tickets["links"][0], "href");
        facts.extend(shared::link(PANEL, "Tickets", &shared::show(&tickets["summary"]), href));
    }
    for which in ["home", "away"] {
        let team = side(game, which);
        let records: Vec<String> = shared::list(&team["records"])
            .iter()
            .take(4)
            .map(|record| format!("{} {}", shared::show(&record["name"]).to_lowercase(), shared::show(&record["summary"])))
            .collect();
        facts.push(ui::node(&format!("{PANEL}.Metadata.Separator"), json!({}), vec![]));
        facts.extend(shared::labels(PANEL, &[(if which == "home" { "Home" } else { "Away" }, shared::show(&team["team"]["displayName"]))]));
        facts.extend(shared::tags(PANEL, "Record", &records));
    }
    facts
}

/// The screen and the texts around its list.
struct Frame<'a> {
    title: &'a str,
    note: &'a str,
}

fn league_menu(view: &mut View, screen: &Value) -> Value {
    let data = json!({"$key": "league", "$save": "league", "pages": 1});
    menu(view, "League", ui::text(screen, "league"), data, LEAGUES.into_iter())
}

fn details_action(view: &mut View, details: bool) -> String {
    let title = if details { "Hide Details" } else { "Show Details" };
    view.action(title, "set", json!({"details": !details, "$keep": {"details": !details}}))
}

fn games(state: &mut Value, mut games: Vec<Value>, frame: &Frame) -> Value {
    let screen = shared::top(state);
    let details = screen["details"] == true;
    let league = known(&LEAGUES, ui::text(&screen, "league"));
    let newest_first = screen["v"] == "scores";
    let mut seen = BTreeSet::new();
    games.retain(|game| {
        let name = format!("{} {}", shared::show(&game["name"]), shared::show(&game["shortName"]));
        let id = ui::text(game, "id");
        !id.is_empty() && shared::matches(&name, ui::text(&screen, "q")) && seen.insert(id.to_owned())
    });
    games.sort_by_cached_key(|game| {
        let time = shared::utc(ui::text(game, "date"));
        let day = time.map(|time| time.with_timezone(&chrono::Local).date_naive());
        (newest_first.then_some(Reverse(day)), time)
    });
    let mut view = View::default();
    let menu = league_menu(&mut view, &screen);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let toggle = details_action(&mut view, details);
    let (shown, pagination) = shared::page(state, games.len());
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for game in games.iter().take(shown) {
        let id = ui::text(game, "id");
        let mut actions = vec![];
        if matches!(phase(game), Phase::Live | Phase::Final) && id.parse::<u64>().is_ok() {
            let target = json!({"v": "plays", "league": league, "id": id, "q": "", "period": "all", "name": shared::show(&game["name"])});
            actions.push(view.action("View Game Details", "push", target));
        }
        if let Some(link) = web::safe_link(ui::text(&game["links"][0], "href")) {
            actions.push(view.action("View Game on ESPN", "open", link));
        }
        actions.extend([toggle.clone(), refresh.clone()]);
        let title = shared::show(&game[if details { "shortName" } else { "name" }]);
        let mut row = shared::row(id, &title, "", &[], &actions);
        row["props"]["accessories"] = json!(game_notes(game));
        row = shared::with_icon(row, &shared::picture(&side(game, "home")["team"]["logo"]));
        if details {
            let table = if matches!(phase(game), Phase::Live | Phase::Final) { line_score(game) } else { String::new() };
            row = shared::with_detail(row, &table, game_facts(game));
        }
        let day = shared::local(&game["date"], "%A, %-d %B");
        match days.last_mut().filter(|(known, _)| *known == day) {
            Some((_, rows)) => rows.push(row),
            None => days.push((day, vec![row])),
        }
    }
    let empty = days.is_empty();
    let mut children: Vec<Value> =
        days.into_iter().map(|(day, rows)| ui::section(if day.is_empty() { "Time not known" } else { &day }, rows)).collect();
    if empty {
        let text = if ui::text(&screen, "q").trim().is_empty() {
            "ESPN lists no games for these days. Outside the season that is normal."
        } else {
            "No game matches the search."
        };
        children.push(ui::empty("List.EmptyView", "No games", text, std::slice::from_ref(&refresh)));
    }
    let props = json!({
        "searchBarPlaceholder": "Search for a team", "actionIds": [refresh], "isShowingDetail": details && !empty,
        "searchBarAccessory": menu, "pagination": pagination,
    });
    let reply = shared::finish(state, view, &format!("{} {}", league_name(league), frame.title), ui::node("List", props, children));
    if frame.note.is_empty() { reply } else { shared::with_notice(reply, frame.note, false) }
}

// ---- Plays ----

fn plays(state: &mut Value, data: &Value) -> Value {
    let screen = shared::top(state);
    let page = &data["gamepackageJSON"];
    let game = &page["header"];
    let live = phase(game) == Phase::Live;
    let logo = |id: &str| {
        let teams = shared::list(&game["competitions"][0]["competitors"]);
        let team = teams.iter().find(|team| !id.is_empty() && ui::text(team, "id") == id);
        team.map(|team| shared::picture(&team["team"]["logos"][0]["href"])).unwrap_or_default()
    };
    let all: Vec<&Value> = shared::list(&page["plays"]).iter().filter(|play| play.is_object()).collect();
    let period = |play: &Value| shared::int(&play["period"]["number"]).unwrap_or(0);
    let mut periods: Vec<(String, String)> = vec![("all".into(), "All Periods".into())];
    for play in &all {
        let number = period(play).to_string();
        if !periods.iter().any(|(known, _)| *known == number) {
            let name = shared::show(&play["period"]["displayValue"]);
            periods.push((number, if name.is_empty() { period_name(period(play)) } else { name }));
        }
    }
    let wanted = ui::text(&screen, "period");
    let mut chosen: Vec<&Value> = all
        .into_iter()
        .filter(|play| wanted == "all" || period(play).to_string() == wanted)
        .filter(|play| {
            shared::matches(&format!("{} {}", shared::show(&play["text"]), shared::show(&play["type"]["text"])), ui::text(&screen, "q"))
        })
        .collect();
    if live {
        chosen.reverse();
    }
    let mut view = View::default();
    let options = periods.iter().map(|(value, title)| (value.as_str(), title.as_str()));
    let menu = menu(&mut view, "Period", wanted, json!({"$key": "period", "pages": 1}), options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let (shown, pagination) = shared::page(state, chosen.len());
    let (away, home) = (side(game, "away"), side(game, "home"));
    let short = |team: &Value| shared::show(&team["team"]["abbreviation"]);
    let mut sections: Vec<(i64, Vec<Value>)> = vec![];
    for (index, play) in chosen.iter().take(shown).enumerate() {
        let text = shared::show(&play["text"]);
        let mut actions = vec![refresh.clone()];
        if !text.is_empty() {
            actions.push(view.action("Copy Play", "copy", text.as_str()));
        }
        let score = format!("{} {} - {} {}", short(away), shared::show(&play["awayScore"]), shared::show(&play["homeScore"]), short(home));
        let clock = format!("{} {}", period_name(period(play)), shared::show(&play["clock"]["displayValue"]));
        let kind = shared::show(&play["type"]["text"]);
        let title = if text.is_empty() { kind.clone() } else { shared::shorten(&text, 70) };
        let row = shared::row(&format!("p{index}"), &title, &kind, &[clock.trim().to_owned(), score.trim().to_owned()], &actions);
        let row = shared::with_icon(row, &logo(ui::text(&play["team"], "id")));
        match sections.last_mut().filter(|(known, _)| *known == period(play)) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((period(play), vec![row])),
        }
    }
    let name = |number: i64| periods.iter().find(|(known, _)| *known == number.to_string()).map_or("", |(_, name)| name);
    let mut children: Vec<Value> = sections.into_iter().map(|(number, rows)| ui::section(name(number), rows)).collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No plays", "ESPN has no plays here.", std::slice::from_ref(&refresh)));
    }
    let props = json!({
        "searchBarPlaceholder": "Search the plays", "actionIds": [refresh], "searchBarAccessory": menu, "pagination": pagination,
    });
    let title = ui::text(&screen, "name").to_owned();
    shared::finish(state, view, &title, ui::node("List", props, children))
}

// ---- Standings and line-ups ----

fn stat(entry: &Value, name: &str) -> Option<i64> {
    shared::list(&entry["stats"]).iter().find(|stat| stat["name"] == name).and_then(|stat| shared::int(&stat["value"]))
}

fn entries<'a>(data: &'a Value, conference: &str) -> Vec<&'a Value> {
    let wanted = |group: &&Value| match conference {
        "eastern" => ui::text(group, "name").starts_with("Eastern"),
        "western" => ui::text(group, "name").starts_with("Western"),
        _ => true,
    };
    let groups = shared::list(&data["children"]).iter().filter(wanted);
    let mut entries: Vec<&Value> = groups.flat_map(|group| shared::list(&group["standings"]["entries"])).collect();
    // Seeds count within a conference, so the whole league is ordered by wins.
    entries.sort_by_key(|entry| {
        let seed = if conference == "league" { None } else { stat(entry, "playoffSeed") };
        (seed.unwrap_or(i64::MAX), Reverse(stat(entry, "wins")), stat(entry, "losses"))
    });
    entries
}

fn standings(state: &mut Value, data: &Value) -> Value {
    let screen = shared::top(state);
    let choice = known(&CHOICES, ui::text(&screen, "choice"));
    let (league, conference) = choice.split_once('_').unwrap_or(("nba", "eastern"));
    let mut view = View::default();
    let menu = menu(&mut view, "League and Conference", choice, json!({"$key": "choice", "$save": "standings"}), CHOICES.into_iter());
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = entries(data, conference)
        .into_iter()
        .filter(|entry| shared::matches(&shared::show(&entry["team"]["displayName"]), ui::text(&screen, "q")))
        .take(100)
        .filter_map(|entry| {
            let (team, name) = (&entry["team"], shared::show(&entry["team"]["displayName"]));
            // The id becomes a part of an address.
            let id = ui::text(team, "id").parse::<u32>().ok()?.to_string();
            let mut actions = vec![view.action("View Roster", "push", json!({"v": "roster", "league": league, "id": id, "q": "", "name": name}))];
            if let Some(link) = web::safe_link(ui::text(&team["links"][0], "href")) {
                actions.push(view.action("View Team on ESPN", "open", link));
            }
            actions.push(refresh.clone());
            let number = |name| stat(entry, name).map(|n| n.to_string()).unwrap_or_default();
            let streak = shared::list(&entry["stats"]).iter().find(|stat| stat["name"] == "streak");
            let streak = streak.map(|stat| shared::show(&stat["displayValue"])).unwrap_or_default();
            let mut notes = vec![json!({"text": format!("W: {}", number("wins"))}), json!({"text": format!("L: {}", number("losses"))})];
            if !streak.is_empty() {
                notes.push(json!({"text": streak, "tooltip": "Streak"}));
            }
            if let Some(seed) = stat(entry, "playoffSeed").filter(|seed| (1..=10).contains(seed)) {
                let colour = if seed <= 6 { "green" } else { "yellow" };
                notes.push(json!({"tag": {"value": seed.to_string(), "color": colour}, "tooltip": "Playoff seed"}));
            }
            let mut row = shared::row(&id, &name, "", &[], &actions);
            row["props"]["accessories"] = json!(notes);
            Some(shared::with_icon(row, &shared::picture(&team["logos"][0]["href"])))
        })
        .collect();
    let title = CHOICES.iter().find(|(name, _)| *name == choice).map_or("", |(_, title)| title);
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No teams", "ESPN lists no matching teams here.", std::slice::from_ref(&refresh))]
    } else {
        vec![ui::section(title, rows)]
    };
    let props = json!({"searchBarPlaceholder": "Search for a team", "actionIds": [refresh], "searchBarAccessory": menu});
    shared::finish(state, view, "Standings", ui::node("List", props, children))
}

/// Not every roster says who is injured. Without that nothing is claimed.
fn health(player: &Value) -> Option<Value> {
    let injuries = player["injuries"].as_array()?;
    let out = injuries.iter().find(|injury| injury["status"] == "Out");
    let (colour, text) = match (out, injuries.first()) {
        (Some(injury), _) => {
            let what = [&injury["details"]["type"], &injury["type"]].into_iter().map(shared::show).find(|text| !text.is_empty());
            ("red", what.map_or("Out".into(), |what| format!("Out: {what}")))
        }
        (None, Some(injury)) => ("orange", shared::show(&injury["status"])),
        (None, None) => ("green", "Healthy".into()),
    };
    Some(json!({"icon": {"source": "Heart", "tintColor": colour}, "tooltip": text}))
}

fn roster(state: &mut Value, data: &Value) -> Value {
    let screen = shared::top(state);
    let details = screen["details"] == true;
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let toggle = view.action(if details { "Hide Player Info" } else { "Show Player Info" }, "set", json!({"details": !details}));
    let rows: Vec<Value> = shared::list(&data["team"]["athletes"])
        .iter()
        .take(100)
        .enumerate()
        .filter_map(|(index, player)| {
            let name = [&player["fullName"], &player["displayName"]].into_iter().map(shared::show).find(|name| !name.is_empty())?;
            let position = shared::show(&player["position"]["displayName"]);
            if !shared::matches(&format!("{name} {position}"), ui::text(&screen, "q")) {
                return None;
            }
            let mut actions = vec![toggle.clone()];
            if let Some(link) = web::safe_link(ui::text(&player["links"][0], "href")) {
                actions.push(view.action("View Player on ESPN", "open", link));
            }
            actions.push(refresh.clone());
            let photo = [&player["headshot"]["href"], &player["headshot"]].into_iter().map(shared::picture).find(|link| !link.is_empty());
            let photo = photo.unwrap_or_default();
            let mut row = shared::row(&format!("r{index}"), &name, if details { "" } else { &position }, &[], &actions);
            row["props"]["accessories"] = json!(health(player).into_iter().collect::<Vec<_>>());
            row = shared::with_icon(row, if photo.is_empty() { "Person" } else { &photo });
            if !details {
                return Some(row);
            }
            let born = &player["birthPlace"];
            let born: Vec<String> = [&born["city"], &born["state"], &born["country"]].into_iter().map(shared::show).filter(|t| !t.is_empty()).collect();
            let salary = shared::int(&player["contract"]["salary"]).map(|sum| format!("${}", shared::grouped(sum)));
            let facts = [
                ("Name", name.clone()),
                ("Position", position),
                ("Height", shared::show(&player["displayHeight"])),
                ("Weight", shared::show(&player["displayWeight"])),
                ("Age", shared::show(&player["age"])),
                ("Birth Place", born.join(", ")),
                ("Jersey", shared::show(&player["jersey"])),
                ("Salary", salary.unwrap_or_default()),
                ("Draft", shared::show(&player["draft"]["displayText"])),
            ];
            let picture = if photo.is_empty() { photo } else { format!("![Photo](<{photo}>)") };
            Some(shared::with_detail(row, &picture, shared::labels(PANEL, &facts)))
        })
        .collect();
    let empty = rows.is_empty();
    let children = if empty {
        vec![ui::empty("List.EmptyView", "No players", "ESPN lists no matching players for this team.", std::slice::from_ref(&refresh))]
    } else {
        rows
    };
    let props = json!({"searchBarPlaceholder": "Search for a player", "actionIds": [refresh], "isShowingDetail": details && !empty});
    let title = ui::text(&screen, "name").to_owned();
    shared::finish(state, view, &title, ui::node("List", props, children))
}

// ---- News ----

fn news(state: &mut Value, data: &Value) -> Value {
    let screen = shared::top(state);
    let details = screen["details"] == true;
    let league = known(&LEAGUES, ui::text(&screen, "league"));
    let mut view = View::default();
    let menu = league_menu(&mut view, &screen);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let toggle = view.action(if details { "Hide Article Info" } else { "Show Article Info" }, "set", json!({"details": !details}));
    let rows: Vec<Value> = shared::list(&data["articles"])
        .iter()
        .take(100)
        .enumerate()
        .filter_map(|(index, article)| {
            let (title, about) = (shared::show(&article["headline"]), shared::show(&article["description"]));
            if title.is_empty() || !shared::matches(&format!("{title} {about}"), ui::text(&screen, "q")) {
                return None;
            }
            let mut actions = vec![];
            if let Some(link) = web::safe_link(ui::text(&article["links"]["web"], "href")) {
                actions.push(view.action("View on ESPN", "open", link.as_str()));
                actions.push(view.action("Copy Link", "copy", link));
            }
            actions.extend([toggle.clone(), refresh.clone()]);
            let picture = shared::picture(&article["images"][0]["url"]);
            let row = shared::row(&format!("n{index}"), &title, "", &[shared::local(&article["published"], "%-d %b %H:%M")], &actions);
            let row = shared::with_icon(row, &picture);
            if !details {
                return Some(row);
            }
            let mut text = if picture.is_empty() { String::new() } else { format!("![Picture](<{picture}>)\n\n") };
            text.push_str(&format!("## {}\n\n{}", ui::escape_markdown(&title), ui::escape_markdown(&about)));
            let facts = [("Published", shared::local(&article["published"], "%-d %B %Y, %H:%M")), ("By", shared::show(&article["byline"]))];
            Some(shared::with_detail(row, &text, shared::labels(PANEL, &facts)))
        })
        .collect();
    let empty = rows.is_empty();
    let children = if empty {
        vec![ui::empty("List.EmptyView", "No headlines", "ESPN has no matching articles at the moment.", std::slice::from_ref(&refresh))]
    } else {
        rows
    };
    let props = json!({
        "searchBarPlaceholder": "Search the headlines", "actionIds": [refresh], "isShowingDetail": details && !empty, "searchBarAccessory": menu,
    });
    shared::finish(state, view, &format!("{} Headlines", league_name(league)), ui::node("List", props, children))
}

// ---- Command ----

/// The first screen, with the choices from the settings or from last time.
async fn first(ctx: &ExtensionContext, command: &str, settings: &Value) -> Value {
    let mut league = ui::text(settings, "league").to_owned();
    let mut details = settings["showDetails"] == true;
    let mut choice = format!("{}_{}", known(&LEAGUES, &league), ui::text(settings, "conference"));
    if settings["useLastValue"] == true {
        let last = shared::remembered(ctx, "league").await;
        league = if last.is_empty() { league } else { last };
        let last = shared::remembered(ctx, "standings").await;
        choice = if last.is_empty() { choice } else { last };
        details = shared::kept(ctx, "details").await.as_bool().unwrap_or(details);
    }
    let league = known(&LEAGUES, &league);
    match command {
        "standings" => json!({"v": "standings", "q": "", "choice": known(&CHOICES, &choice)}),
        "headlines" => json!({"v": "news", "q": "", "league": league, "details": false}),
        "scores" => json!({"v": "scores", "q": "", "league": league, "details": details}),
        _ => json!({"v": "schedule", "q": "", "league": league, "details": details}),
    }
}

/// A failed list keeps its menu, so another league can still be chosen.
fn failed(state: &mut Value, reason: &str) -> Value {
    let screen = shared::top(state);
    let mut view = View::default();
    let menu = match ui::text(&screen, "v") {
        "standings" => {
            let data = json!({"$key": "choice", "$save": "standings"});
            Some(menu(&mut view, "League and Conference", ui::text(&screen, "choice"), data, CHOICES.into_iter()))
        }
        "plays" | "roster" => None,
        _ => Some(league_menu(&mut view, &screen)),
    };
    let refresh = [view.action("Refresh", "refresh", Value::Null)];
    let empty = ui::empty("List.EmptyView", "ESPN", &format!("Could not load: {reason}"), &refresh);
    let mut root = ui::node("List", json!({"actionIds": refresh}), vec![empty]);
    if let Some(menu) = menu {
        root["props"]["searchBarAccessory"] = menu;
    }
    shared::finish(state, view, "ESPN", root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if op == "extension:run-command" || !state["nav"].is_array() { first(ctx, command, &payload["preferences"]).await } else { Value::Null };
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    let screen = shared::top(state);
    let league = known(&LEAGUES, ui::text(&screen, "league"));
    let id = ui::text(&screen, "id");
    let drawn = match ui::text(&screen, "v") {
        "schedule" => {
            let url = page_url(league, "schedule", "dates", &Utc::now().format("%Y%m%d").to_string());
            let frame = Frame { title: "Schedule", note: "" };
            feed(url, "/content/schedule", fresh).await.map(|data| games(state, scheduled(&data), &frame))
        }
        "scores" => scores(league, ui::text(&payload["preferences"], "numDaysScores"), fresh)
            .await
            .map(|(found, note)| games(state, found, &Frame { title: "Scores", note: &note })),
        "plays" => feed(page_url(league, "playbyplay", "gameId", id), "/gamepackageJSON/header", fresh).await.map(|data| plays(state, &data)),
        "roster" => {
            feed(format!("{API}/{league}/teams/{id}?enable=roster"), "/team/athletes", fresh).await.map(|data| roster(state, &data))
        }
        "news" => feed(format!("{API}/{league}/news"), "/articles", fresh).await.map(|data| news(state, &data)),
        _ => {
            let league = ui::text(&screen, "choice").split('_').next().map_or("nba", |league| known(&LEAGUES, league));
            let kind = if league == "wnba" { "0" } else { "1" };
            let query = [("region", "us"), ("lang", "en"), ("contentorigin", "espn"), ("type", kind), ("level", "2")];
            feed(shared::address(&format!("{TABLES}/{league}/standings"), &query), "/children", fresh).await.map(|data| standings(state, &data))
        }
    };
    Ok(drawn.unwrap_or_else(|reason| failed(state, &reason)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(state: &str, completed: bool) -> Value {
        json!({"id": "1", "date": "2026-12-25T17:00Z", "competitions": [{
            "status": {"period": 6, "type": {"state": state, "completed": completed, "description": "Postponed"}},
            "competitors": [
                {"homeAway": "away", "score": "9", "team": {"abbreviation": "A|B"}, "linescores": [{"value": 4.0}, {"displayValue": "5"}]},
                {"homeAway": "home", "score": 11, "team": {"abbreviation": "H"}, "linescores": [1, 2, 3, 4, 5]},
            ]}]})
    }

    #[test]
    fn days_are_counted_in_utc_and_bounded() {
        let today = "2026-03-01T00:30:00Z".parse().unwrap();
        assert_eq!(score_days(today, "2"), ["20260301", "20260228", "20260227"]);
        for (text, days) in [("", 1), ("x", 1), ("-4", 1), ("1.9", 2), ("NaN", 1), ("inf", 1), ("9e99", 31)] {
            assert_eq!(score_days(today, text).len(), days, "{text}");
        }
    }

    #[test]
    fn every_phase_has_its_note() {
        assert!(game_notes(&game("in", false))[0]["text"] == "2OT: A|B 9 - 11 H");
        assert_eq!(game_notes(&game("post", true))[0]["text"], "A|B 9 - 11 H");
        assert_eq!(game_notes(&game("post", false)), [json!({"text": "Postponed"})]);
        assert!(phase(&Value::Null) == Phase::Coming && phase(&json!("x")) == Phase::Coming);
    }

    #[test]
    fn the_table_keeps_its_shape() {
        let table = line_score(&game("post", true));
        assert!(table.starts_with("| | Q1 | Q2 | Q3 | Q4 | OT | T |\n") && table.contains("| A\\|B | 4"), "{table}");
        assert!(table.lines().skip(1).all(|line| line.replace("\\|", "").matches('|').count() == 8), "{table}");
        assert_eq!(line_score(&Value::Null).lines().count(), 4);
    }

    #[test]
    fn a_conference_is_ordered_by_seed_and_the_league_by_wins() {
        let team = |id: &str, seed: i64, wins: i64| json!({"team": {"id": id}, "stats": [{"name": "playoffSeed", "value": seed}, {"name": "wins", "value": wins}]});
        let data = json!({"children": [
            {"name": "Eastern Conference", "standings": {"entries": [team("1", 2, 9), team("2", 1, 8)]}},
            {"name": "Western Conference", "standings": {"entries": [team("3", 1, 10)]}}, 7]});
        let ids = |conference| entries(&data, conference).iter().map(|entry| ui::text(&entry["team"], "id").to_owned()).collect::<Vec<_>>();
        assert_eq!((ids("eastern"), ids("league")), (vec!["2".to_owned(), "1".into()], vec!["3".to_owned(), "1".into(), "2".into()]));
    }

    #[test]
    fn nothing_is_claimed_about_unknown_health() {
        assert_eq!(health(&json!({})), None);
        assert_eq!(health(&json!({"injuries": []})).unwrap()["tooltip"], "Healthy");
        let hurt = json!({"injuries": [{"status": "Day-To-Day"}, {"status": "Out", "details": {"type": "Knee"}}]});
        assert_eq!(health(&hurt).unwrap()["tooltip"], "Out: Knee");
    }
}
