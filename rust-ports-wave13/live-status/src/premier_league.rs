//! Premier League: tables, fixtures, results, clubs, players and awards from the public feeds
//! behind premierleague.com.
use crate::shared::{self, age, first, id, int, list, show, Phase, Step};
use chrono::{DateTime, Datelike, Duration as Span, Local, NaiveDate, NaiveDateTime, Utc};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "The Premier League";
const API: &str = "https://sdp-prem-prod.premier-league-prod.pulselive.com/api";
const CONTENT: &str = "https://api.premierleague.com";
const CONFIG: &str = "https://resources.premierleague.com/premierleague25/config";
const IMAGES: &str = "https://resources.premierleague.com/premierleague25";
const SITE: &str = "https://www.premierleague.com/en";
const LEAGUE: &str = "8";
const COMPETITIONS: [(&str, &str); 7] = [
    (LEAGUE, "Premier League"),
    ("1", "FA Cup"),
    ("2", "EFL Cup"),
    ("5", "Champions League"),
    ("6", "Europa League"),
    ("1125", "Conference League"),
    ("1211", "Summer Series"),
];
const LIST_POLL: u64 = 60_000;
const MATCH_POLL: u64 = 30_000;
/// Data that changes a few times a year.
const RARELY: Duration = Duration::from_secs(6 * 3600);
const PAGE: usize = 25;
const MAX_PAGES: usize = 4;

// ---- Matches ----


/// Last Sunday of a month.
fn last_sunday(year: i32, month: u32) -> Option<NaiveDate> {
    let last = NaiveDate::from_ymd_opt(year, month, 31)?;
    Some(last - Span::days(i64::from(last.weekday().num_days_from_sunday())))
}

/// Hours that London is ahead of UTC.
fn london_offset(time: DateTime<Utc>) -> i64 {
    let change = |month| Some(last_sunday(time.year(), month)?.and_hms_opt(1, 0, 0)?.and_utc());
    match (change(3), change(10)) {
        (Some(start), Some(end)) if time >= start && time < end => 1,
        _ => 0,
    }
}

/// The feed gives wall clock time in England together with the name of the zone.
fn kickoff(game: &Value) -> Option<DateTime<Utc>> {
    let wall = NaiveDateTime::parse_from_str(ui::text(game, "kickoff"), "%Y-%m-%d %H:%M:%S").ok()?.and_utc();
    let hours = match ui::text(game, "kickoffTimezone") {
        "BST" => 1,
        "GMT" | "UTC" => 0,
        _ => london_offset(wall),
    };
    Some(wall - Span::hours(hours))
}

/// The same clock, for a filter in a request.
fn london(time: DateTime<Utc>) -> String {
    (time + Span::hours(london_offset(time))).format("%Y-%m-%d%%20%H:00:00").to_string()
}

fn minute(clock: &str) -> String {
    match clock.trim_end_matches(['\'', '’']) {
        "" | "0" => String::new(),
        minute => format!(" {minute}'"),
    }
}

/// The state of a match in words. Period names other than the common ones were never seen
/// while this was written, so unknown ones are shown as a running match on the day only.
fn status(game: &Value, now: DateTime<Utc>) -> (Phase, String) {
    let period = ui::text(game, "period").to_lowercase();
    let result = ui::text(game, "resultType").to_lowercase();
    let either = |word: &str| period.contains(word) || result.contains(word);
    let clock = minute(&show(&game["clock"]));
    for (word, label) in [("postpone", "Postponed"), ("abandon", "Abandoned"), ("cancel", "Cancelled")] {
        if either(word) {
            return (Phase::Off, label.into());
        }
    }
    if period == "fulltime" {
        let how = if either("penalt") || either("shoot") {
            "After penalties"
        } else if either("extra") {
            "After extra time"
        } else {
            "Full time"
        };
        return (Phase::Finished, how.into());
    }
    if period == "prematch" || period.is_empty() {
        return (Phase::Upcoming, String::new());
    }
    let label = match period.as_str() {
        p if p.contains("suspend") => "Suspended".into(),
        p if p.contains("shoot") || p.contains("penalt") => "Penalties".into(),
        p if p.contains("extra") && p.contains("half") && p.contains("time") => "Extra time, break".into(),
        p if p.contains("extra") => format!("Extra time{clock}"),
        p if p.starts_with("fulltime") => "Extra time next".into(),
        "halftime" => "Half-time".into(),
        "firsthalf" => format!("First half{clock}"),
        "secondhalf" => format!("Second half{clock}"),
        _ => format!("Live{clock}"),
    };
    // A feed that forgets to end a match must not be polled for ever.
    match kickoff(game) {
        Some(start) if now - start > Span::hours(6) => (Phase::Finished, "Result not confirmed".into()),
        _ => (Phase::Live, label),
    }
}

fn team(team: &Value) -> String {
    first(&[show(&team["shortName"]), show(&team["name"]), "To be decided".into()])
}

/// "2–1", with the shoot-out when there was one; empty before kick-off.
fn score(game: &Value) -> String {
    let (Some(home), Some(away)) = (int(&game["homeTeam"]["score"]), int(&game["awayTeam"]["score"])) else {
        return String::new();
    };
    match (int(&game["homePenaltyScore"]), int(&game["awayPenaltyScore"])) {
        (Some(h), Some(a)) if h + a > 0 => format!("{home}–{away} ({h}–{a} pens)"),
        _ => format!("{home}–{away}"),
    }
}

fn versus(game: &Value) -> String {
    let (home, away) = (team(&game["homeTeam"]), team(&game["awayTeam"]));
    match score(game) {
        score if score.is_empty() => format!("{home} – {away}"),
        score => format!("{home} {score} {away}"),
    }
}

fn unsure(game: &Value) -> bool {
    game["tbc"] == true || int(&game["tbc"]).is_some_and(|n| n != 0)
}

fn starts(game: &Value) -> String {
    match kickoff(game) {
        Some(time) if unsure(game) => {
            format!("{}, time to be confirmed", shared::day(time.with_timezone(&Local).date_naive(), shared::today()))
        }
        Some(time) => shared::local_moment(time),
        None => "Date to be confirmed".into(),
    }
}

fn badge(team: &Value) -> String {
    match id(&team["id"]) {
        id if id.is_empty() => String::new(),
        id => format!("{IMAGES}/badges/{id}.png"),
    }
}

fn photo(player: &str) -> String {
    format!("{IMAGES}/photos/players/110x140/{player}.png")
}

fn match_url(id: &str) -> String {
    format!("{SITE}/match/{id}")
}

/// A name as part of an address; the site only reads the number before it.
fn slug(name: &str) -> String {
    let words: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    match words.split_whitespace().collect::<Vec<_>>().join("-") {
        slug if slug.is_empty() => "profile".into(),
        slug => slug,
    }
}

fn club_url(id: &str, name: &str) -> String {
    format!("{SITE}/clubs/{id}/{}/overview", slug(name))
}

fn player_url(id: &str, name: &str) -> String {
    format!("{SITE}/players/{id}/{}/overview", slug(name))
}

fn match_row(view: &mut ui::View, game: &Value, now: DateTime<Utc>, common: &[String]) -> Option<Value> {
    let key = id(&game["matchId"]);
    if key.is_empty() {
        return None;
    }
    let (phase, label) = status(game, now);
    let when = match (phase, kickoff(game)) {
        (Phase::Upcoming, Some(time)) if !unsure(game) => time.with_timezone(&Local).format("%H:%M").to_string(),
        (Phase::Upcoming, _) => "Time to be confirmed".into(),
        (Phase::Finished, _) if label == "Full time" => String::new(),
        _ => label,
    };
    let round = match (show(&game["round"]), int(&game["matchWeek"])) {
        (round, _) if !round.is_empty() => round,
        (_, Some(week)) if id(&game["competitionId"]) == LEAGUE => format!("Week {week}"),
        _ => String::new(),
    };
    let mut actions = vec![
        view.action("Show Match", "push", json!({"v": "match", "id": key})),
        view.action("Open on premierleague.com", "open", match_url(&key)),
    ];
    if let Some(time) = kickoff(game) {
        actions.push(view.action("Start List from Here", "set", json!({"from": time.timestamp(), "pages": 1})));
    }
    actions.extend_from_slice(common);
    let row = shared::row(
        &format!("match-{key}"),
        &versus(game),
        &show(&game["ground"]),
        &badge(&game["homeTeam"]),
        &[show(&game["competition"]), round, when],
        &actions,
    );
    Some(shared::keywords(
        row,
        &[show(&game["homeTeam"]["name"]), show(&game["awayTeam"]["name"]), show(&game["homeTeam"]["abbr"]), show(&game["awayTeam"]["abbr"])],
    ))
}

/// One page of matches before or after a point in time, across seasons.
fn matches_url(past: bool, from: DateTime<Utc>, competition: &str, club: &str) -> String {
    let (order, sign, from) = match past {
        // Whole hours keep the address the same while pages are added.
        true => ("desc", "%3C", from + Span::hours(1)),
        false => ("asc", "%3E", from),
    };
    let mut url = format!("{API}/v2/matches?_limit={PAGE}&_sort=kickoff:{order}&kickoff{sign}{}=", london(from));
    for (key, value) in [("competition", competition), ("team", club)] {
        if !value.is_empty() {
            url.push_str(&format!("&{key}={value}"));
        }
    }
    url
}

fn safe_cursor(page: &Value) -> Option<&str> {
    let cursor = page["pagination"]["_next"].as_str()?;
    let safe = cursor.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_=+/.".contains(&b));
    (safe && !cursor.is_empty() && cursor.len() < 2000).then_some(cursor)
}

/// The first `pages` pages of a list and whether there are more.
async fn paged(url: &str, pages: usize, fresh: bool) -> Result<(Vec<Value>, bool), String> {
    let (mut rows, mut address) = (vec![], url.to_owned());
    for page in 0..pages {
        // Only the first page can change while it is being looked at.
        let keep = if page == 0 { age(fresh) } else { Duration::from_secs(600) };
        let data = shared::get(SERVICE, &address, keep).await?;
        let found = data["data"].as_array().ok_or("The Premier League feed has changed")?;
        rows.extend(found.iter().cloned());
        match safe_cursor(&data) {
            Some(cursor) if !found.is_empty() => {
                address = format!("{url}&_next={}", cursor.replace('+', "%2B").replace('=', "%3D"));
            }
            _ => return Ok((rows, false)),
        }
    }
    Ok((rows, true))
}

async fn matches(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let past = screen["past"] == true;
    let title = if past { "Matches" } else { "Fixtures" };
    let by_club = screen["by"] == "club";
    let club = id(&screen["club"]);
    let competition = if by_club { String::new() } else { first(&[id(&screen["competition"]), LEAGUE.into()]) };
    let now = Utc::now();
    let chosen = int(&screen["from"]).and_then(|seconds| DateTime::from_timestamp(seconds, 0));
    let from = match chosen {
        // The filter is exclusive, and the chosen match belongs to the list.
        Some(time) if past => time,
        Some(time) => time - Span::hours(1),
        None if past => now,
        // Matches that started a moment ago are still being played.
        None => now - Span::hours(4),
    };
    let pages = int(&screen["pages"]).unwrap_or(1).clamp(1, MAX_PAGES as i64) as usize;
    let filter = if by_club && club.is_empty() { LEAGUE } else { &competition };
    let (games, more) = paged(&matches_url(past, from, filter, &club), pages, fresh).await?;

    let mut view = ui::View::default();
    let dropdown = if by_club {
        let mut options = vec![(String::new(), "All Clubs".to_owned())];
        let seasons = seasons(fresh).await?;
        options.extend(clubs_of(&seasons, "").await?.iter().map(|t| (id(&t["id"]), show(&t["name"]))));
        if !options.iter().any(|(value, _)| *value == club) {
            options.push((club.clone(), first(&[show(&screen["name"]), "Selected club".into()])));
        }
        shared::choice(&mut view, "Club", &club, "club", json!({"pages": 1, "from": null}), &options)
    } else {
        let options: Vec<_> = COMPETITIONS.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        shared::choice(&mut view, "Competition", &competition, "competition", json!({"pages": 1, "from": null}), &options)
    };
    let mut common = vec![];
    if chosen.is_some() {
        common.push(view.action("Back to Today", "set", json!({"from": null, "pages": 1})));
    }
    let other = json!({"v": "matches", "past": !past, "by": screen["by"], "club": screen["club"],
        "competition": screen["competition"], "name": screen["name"]});
    common.push(view.action(if past { "Show Fixtures" } else { "Show Results" }, "push", other));
    common.push(view.action("Refresh", "refresh", Value::Null));

    let mut seen = std::collections::BTreeSet::new();
    let (mut sections, mut live): (Vec<(String, Vec<Value>)>, bool) = (vec![], false);
    for game in &games {
        let (phase, _) = status(game, now);
        let belongs = match phase {
            Phase::Finished => past,
            Phase::Live | Phase::Upcoming => !past,
            // A match that was called off stays where its date is.
            Phase::Off => past == kickoff(game).is_some_and(|time| time < now),
        };
        if !belongs || !seen.insert(id(&game["matchId"])) {
            continue;
        }
        let Some(row) = match_row(&mut view, game, now, &common) else { continue };
        live |= phase == Phase::Live;
        let day = match kickoff(game) {
            _ if phase == Phase::Live => "Live".into(),
            Some(time) => shared::day(time.with_timezone(&Local).date_naive(), shared::today()),
            None => "Date to be confirmed".into(),
        };
        match sections.last_mut().filter(|(title, _)| *title == day) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((day, vec![row])),
        }
    }
    if sections.is_empty() && !more {
        let text = if past { "No results for this selection." } else { "No matches are scheduled for this selection." };
        return Ok(shared::notice(state, view, title, text, &common, Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Filter by team or ground",
            "searchBarAccessory": dropdown,
            "actionIds": common,
            "pagination": {"hasMore": more && pages < MAX_PAGES},
        }),
        sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect(),
    );
    Ok(shared::finish(state, view, title, root, live.then_some(LIST_POLL)))
}

/// Names of everyone in the two squads of a match.
fn names(lineups: &Value) -> BTreeMap<String, String> {
    ["home_team", "away_team"]
        .iter()
        .flat_map(|side| list(&lineups[side]["players"]))
        .map(|player| (id(&player["id"]), person(player)))
        .collect()
}

fn person(player: &Value) -> String {
    let name = &player["name"];
    let full = format!("{} {}", show(&player["firstName"]), show(&player["lastName"]));
    let parts = format!("{} {}", show(&name["first"]), show(&name["last"]));
    first(&[
        show(name),
        show(&name["display"]),
        show(&name["known"]),
        show(&player["knownName"]),
        full.trim().into(),
        parts.trim().into(),
        "Unknown".into(),
    ])
}

/// "45+4'" from the running minute the feed gives.
fn event_minute(event: &Value) -> (i64, String) {
    let minute = int(&event["time"]).unwrap_or(0);
    let period = ui::text(event, "period").to_lowercase();
    let end = match period.as_str() {
        "firsthalf" => 45,
        "secondhalf" => 90,
        p if p.contains("extra") && p.contains("first") => 105,
        p if p.contains("extra") && p.contains("second") => 120,
        _ => i64::MAX,
    };
    let text = if minute > end { format!("{end}+{}'", minute - end) } else { format!("{minute}'") };
    let order = match end {
        45 => 0,
        90 => 1000,
        105 => 2000,
        120 => 3000,
        _ => 4000,
    };
    (order + minute, text)
}

/// Goals and red cards in order, as markdown.
fn story(game: &Value, events: &Value, lineups: &Value) -> String {
    let names = names(lineups);
    let name = |key: &Value| ui::escape_markdown(names.get(&id(key)).map_or("Unknown player", String::as_str));
    let mut lines: Vec<(i64, String)> = vec![];
    for side in ["homeTeam", "awayTeam"] {
        let club = ui::escape_markdown(&team(&game[side]));
        for goal in list(&events[side]["goals"]) {
            let (order, minute) = event_minute(goal);
            let kind = match ui::text(goal, "goalType") {
                "Penalty" => " (penalty)",
                "Own" => " (own goal)",
                _ => "",
            };
            let assist = match id(&goal["assistPlayerId"]) {
                key if key.is_empty() => String::new(),
                _ => format!(", assisted by {}", name(&goal["assistPlayerId"])),
            };
            lines.push((order, format!("- **{minute}** Goal for {club}: {}{kind}{assist}", name(&goal["playerId"]))));
        }
        for card in list(&events[side]["cards"]) {
            let kind = match ui::text(card, "type") {
                "Red" => "Red card",
                "SecondYellow" => "Second yellow card",
                _ => continue,
            };
            let (order, minute) = event_minute(card);
            lines.push((order, format!("- **{minute}** {kind}: {}, {club}", name(&card["playerId"]))));
        }
    }
    lines.sort_by_key(|(order, _)| *order);
    lines.into_iter().take(60).map(|(_, line)| line).collect::<Vec<_>>().join("\n")
}

async fn game(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let [main, events, officials, lineups] = [
        format!("{API}/v2/matches/{key}"),
        format!("{API}/v1/matches/{key}/events"),
        format!("{API}/v1/matches/{key}/officials"),
        format!("{API}/v3/matches/{key}/lineups"),
    ];
    let keep = age(fresh);
    let (main, events, officials, lineups) = tokio::join!(
        shared::get(SERVICE, &main, keep),
        shared::get(SERVICE, &events, keep),
        shared::get(SERVICE, &officials, RARELY.min(Duration::from_secs(600))),
        shared::get(SERVICE, &lineups, keep),
    );
    let data = main?;
    if id(&data["matchId"]).is_empty() {
        return Err("The Premier League feed has changed".into());
    }
    // Before kick-off these have no data yet, which is not a failure of the page.
    let missing = Arc::new(Value::Null);
    let events = events.unwrap_or_else(|_| missing.clone());
    let lineups = lineups.unwrap_or_else(|_| missing.clone());
    let officials = officials.unwrap_or(missing);

    let (phase, label) = status(&data, Utc::now());
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(&versus(&data)));
    let headline = match phase {
        Phase::Upcoming => {
            let left = kickoff(&data).map(|time| shared::countdown(time - Utc::now())).unwrap_or_default();
            format!("Kick-off {}{}", starts(&data), if left.is_empty() { left } else { format!(" ({left})") })
        }
        _ => label.clone(),
    };
    markdown.push_str(&ui::escape_markdown(&headline));
    markdown.push_str("\n\n");
    markdown.push_str(&story(&data, &events, &lineups));

    let mut view = ui::View::default();
    let name = versus(&data);
    let mut actions = vec![view.action("Open on premierleague.com", "open", match_url(&key))];
    let push = |view: &mut ui::View, title: &str, v: &str| view.action(title, "push", json!({"v": v, "id": key, "name": name}));
    if phase != Phase::Upcoming {
        actions.push(push(&mut view, "Commentary", "commentary"));
    }
    actions.push(push(&mut view, "Line-ups", "lineups"));
    if phase == Phase::Finished {
        actions.push(push(&mut view, "Match Report", "report"));
    }
    for side in ["homeTeam", "awayTeam"] {
        let (club, name) = (id(&data[side]["id"]), team(&data[side]));
        if !club.is_empty() {
            let title = format!("Results of {name}");
            actions.push(view.action(&title, "push", json!({"v": "matches", "past": true, "by": "club", "club": club, "name": name})));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let half = match (int(&data["homeTeam"]["halfTimeScore"]), int(&data["awayTeam"]["halfTimeScore"])) {
        (Some(home), Some(away)) if phase == Phase::Finished => format!("{home}–{away}"),
        _ => String::new(),
    };
    let official = |kind: &str| {
        list(&officials["matchOfficials"])
            .iter()
            .find(|o| o["type"] == kind)
            .map(|o| show(&o["official"]["name"]))
            .unwrap_or_default()
    };
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node(
        "Detail.Metadata",
        json!({}),
        shared::labels(
            "Detail",
            &[
                ("Status", first(&[label, "Scheduled".into()])),
                ("Kick-off", starts(&data)),
                ("Half-time", half),
                ("Competition", show(&data["competition"])),
                ("Round", first(&[show(&data["round"]), int(&data["matchWeek"]).map(|n| format!("Matchweek {n}")).unwrap_or_default()])),
                ("Ground", show(&data["ground"])),
                ("Attendance", int(&data["attendance"]).filter(|n| *n > 0).map(grouped).unwrap_or_default()),
                ("Referee", official("Referee")),
                ("Video referee", official("Video Assistant Referee")),
            ],
        ),
    );
    Ok(shared::finish(state, view, &name, root, (phase == Phase::Live).then_some(MATCH_POLL)))
}

fn grouped(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::from(if number < 0 { "-" } else { "" });
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}

/// A row for every note, in the order of the feed.
async fn commentary(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let pages = int(&screen["pages"]).unwrap_or(1).clamp(1, MAX_PAGES as i64) as usize;
    let url = format!("{API}/v2/matches/{key}/commentary?lang=en&_limit=50&_sort=timestamp:desc");
    let (notes, more) = paged(&url, pages, fresh).await?;
    let mut view = ui::View::default();
    let actions = vec![
        view.action("Open on premierleague.com", "open", format!("{}?tab=commentary", match_url(&key))),
        view.action("Refresh", "refresh", Value::Null),
    ];
    if notes.is_empty() {
        return Ok(shared::notice(state, view, "Commentary", "There is no commentary for this match.", &actions, None));
    }
    let mut same_time: BTreeMap<String, usize> = BTreeMap::new();
    let rows = notes
        .iter()
        .map(|note| {
            let kind = ui::text(note, "type").to_lowercase();
            let icon = match kind.split_whitespace().next().unwrap_or_default() {
                "goal" | "penalty" | "own" => "⚽",
                "yellow" => "🟨",
                "red" | "secondyellow" => "🟥",
                "substitution" => "🔁",
                "start" | "end" => "⏱",
                _ => "",
            };
            let text = show(&note["comment"]);
            // Named after its time, so that new notes do not move the selection.
            let time = id(&json!(ui::text(note, "timestamp").replace(['-', ' ', ':'], "")));
            let count = same_time.entry(time.clone()).or_default();
            *count += 1;
            let row = shared::row(
                &format!("note-{time}-{count}"),
                &text,
                "",
                icon,
                &[show(&note["time"])],
                &actions,
            );
            // Long notes do not fit into one line.
            let mut row = shared::with_detail(row, shared::labels("List.Item.Detail", &[("Minute", show(&note["time"]))]));
            row["children"][0]["props"]["markdown"] = json!(ui::escape_markdown(&text));
            row
        })
        .collect();
    let root = ui::node(
        "List",
        json!({"isShowingDetail": true, "actionIds": actions, "pagination": {"hasMore": more && pages < MAX_PAGES}}),
        rows,
    );
    Ok(shared::finish(state, view, &format!("Commentary: {}", show(&screen["name"])), root, None))
}

async fn lineups(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let data = shared::get(SERVICE, &format!("{API}/v3/matches/{key}/lineups"), age(fresh)).await?;
    let mut view = ui::View::default();
    let common = vec![
        view.action("Open on premierleague.com", "open", match_url(&key)),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut sections = vec![];
    for (side, fallback) in [("home_team", "Home"), ("away_team", "Away")] {
        let data = &data[side];
        let players: BTreeMap<String, &Value> = list(&data["players"]).iter().map(|p| (id(&p["id"]), p)).collect();
        let formation = &data["formation"];
        let manager = list(&data["managers"]).first().map(person).unwrap_or_default();
        let shape = show(&formation["formation"]);
        let starting: Vec<&Value> = list(&formation["lineup"]).iter().flat_map(list).collect();
        let bench: Vec<&Value> = list(&formation["subs"]).iter().collect();
        for (part, ids) in [("starting", starting), ("bench", bench)] {
            let rows: Vec<Value> = ids
                .iter()
                .filter_map(|key| {
                    let key = id(key);
                    let player = players.get(&key)?;
                    let name = person(player);
                    let mut actions = vec![view.action("Show Player", "push", json!({"v": "player", "id": key, "name": name}))];
                    actions.extend_from_slice(&common);
                    let captain = if player["isCaptain"] == true { "Captain".into() } else { String::new() };
                    Some(shared::row(
                        &format!("{side}-{key}"),
                        &name,
                        &show(&player["position"]),
                        &photo(&key),
                        &[captain, show(&player["shirtNum"])],
                        &actions,
                    ))
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            let details = [shape.clone(), manager.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
            let title = match part {
                "starting" => format!("{fallback}: {details}"),
                _ => format!("{fallback}: bench"),
            };
            sections.push(ui::section(title.trim_end_matches(": "), rows));
        }
    }
    if sections.is_empty() {
        let text = "The clubs name their teams about an hour before kick-off.";
        return Ok(shared::notice(state, view, "No line-ups yet", text, &common, None));
    }
    let root = ui::node("List", json!({"actionIds": common}), sections);
    Ok(shared::finish(state, view, &format!("Line-ups: {}", show(&screen["name"])), root, None))
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "rsquo" => '’',
        "lsquo" => '‘',
        "rdquo" => '”',
        "ldquo" => '“',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "pound" => '£',
        "euro" => '€',
        "eacute" => 'é',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// The paragraphs of an article as escaped markdown. A paragraph in bold is a heading.
fn article(html: &str) -> String {
    let (mut out, mut para, mut bold) = (String::new(), String::new(), String::new());
    let (mut strong, mut item, mut hidden) = (false, false, false);
    let mut rest = html;
    let mut flush = |para: &mut String, bold: &mut String, item: &mut bool| {
        let text = ui::escape_markdown(&ui::clean_line(para, 20_000));
        if !text.is_empty() {
            let heading = ui::clean_line(bold, 20_000) == ui::clean_line(para, 20_000);
            out.push_str(if *item { "- " } else if heading { "## " } else { "" });
            out.push_str(&text);
            out.push_str("\n\n");
        }
        para.clear();
        bold.clear();
        *item = false;
    };
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            let Some((tag, tail)) = after.split_once('>') else { break };
            rest = tail;
            let name: String = tag.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '/').collect();
            match name.trim_end_matches('/').to_ascii_lowercase().as_str() {
                "script" | "style" => hidden = !tag.ends_with('/'),
                "/script" | "/style" => hidden = false,
                "strong" | "b" | "h1" | "h2" | "h3" | "h4" => {
                    if name.starts_with(['h', 'H']) {
                        flush(&mut para, &mut bold, &mut item);
                    }
                    strong = true;
                }
                "/strong" | "/b" => strong = false,
                "/h1" | "/h2" | "/h3" | "/h4" => {
                    strong = false;
                    flush(&mut para, &mut bold, &mut item);
                }
                "li" => {
                    flush(&mut para, &mut bold, &mut item);
                    item = true;
                }
                "p" | "/p" | "br" | "div" | "/div" | "/li" | "ul" | "/ul" | "tr" | "/tr" => {
                    // A paragraph inside a list entry keeps the bullet.
                    if !(item && para.trim().is_empty() && name.eq_ignore_ascii_case("p")) {
                        flush(&mut para, &mut bold, &mut item);
                    }
                }
                "td" | "th" => para.push(' '),
                _ => {}
            }
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        let (text, tail) = rest.split_at(end);
        rest = tail;
        if hidden {
            continue;
        }
        let mut pieces = text.split('&');
        let mut plain = pieces.next().unwrap_or_default().to_owned();
        for piece in pieces {
            match piece.split_once(';').and_then(|(name, tail)| Some((entity(name)?, tail))) {
                Some((character, tail)) => {
                    plain.push(character);
                    plain.push_str(tail);
                }
                None => {
                    plain.push('&');
                    plain.push_str(piece);
                }
            }
        }
        para.push_str(&plain);
        if strong {
            bold.push_str(&plain);
        }
    }
    flush(&mut para, &mut bold, &mut item);
    out
}

async fn report(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let url = format!(
        "{CONTENT}/content/premierleague/TEXT/en?references=SDP_FOOTBALL_MATCH:{key}&tagNames=Match%20Report&detail=DETAILED"
    );
    let data = shared::get(SERVICE, &url, age(fresh)).await?;
    let report = list(&data["content"]).first().cloned().unwrap_or(Value::Null);
    let text = article(&ui::bounded(ui::text(&report, "body"), 200_000));
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open on premierleague.com", "open", match_url(&key))];
    for side in ["home", "away"] {
        let link = web::safe_link(ui::text(&report["metadata"], &format!("{side}TeamMatchReportURL")));
        let label = show(&report["metadata"][format!("{side}TeamMatchReportLinkText")]);
        if let Some(link) = link {
            actions.push(view.action(&format!("Open {}", first(&[label, "Club Report".into()])), "open", link));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    if text.is_empty() {
        let text = "The league has not published a report for this match.";
        return Ok(shared::notice(state, view, "No report", text, &actions, None));
    }
    let name = show(&screen["name"]);
    let markdown = format!("# {}\n\n{text}", ui::escape_markdown(&name));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    Ok(shared::finish(state, view, &name, root, None))
}

// ---- Seasons and clubs ----

/// The season that is being played, or the coming one in summer.
fn expected_season(today: NaiveDate) -> i32 {
    if today.month() >= 7 { today.year() } else { today.year() - 1 }
}

async fn seasons(fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{CONFIG}/season-config/competitions/{LEAGUE}.json");
    let data = shared::get(SERVICE, &url, if fresh { shared::FRESH } else { RARELY }).await?;
    if list(&data["seasons"]).iter().all(|season| id(&season["seasonId"]).is_empty()) {
        return Err("The Premier League feed has changed".into());
    }
    Ok(data)
}

/// The chosen season, or the newest one that has started to exist.
fn season_of(seasons: &Value, chosen: &str, today: NaiveDate) -> String {
    let ids: Vec<String> = list(&seasons["seasons"]).iter().map(|s| id(&s["seasonId"])).filter(|s| !s.is_empty()).collect();
    let expected = expected_season(today);
    if ids.iter().any(|id| id == chosen) {
        return chosen.to_owned();
    }
    ids.iter()
        .filter_map(|id| Some((id.parse::<i32>().ok().filter(|year| *year <= expected)?, id)))
        .max()
        .map(|(_, id)| id.clone())
        .or_else(|| ids.first().cloned())
        .unwrap_or_default()
}

fn season_choice(view: &mut ui::View, seasons: &Value, season: &str) -> Value {
    let options: Vec<(String, String)> = list(&seasons["seasons"])
        .iter()
        .map(|s| (id(&s["seasonId"]), show(&s["label"])))
        .filter(|(value, _)| !value.is_empty())
        .collect();
    shared::choice(view, "Season", season, "season", json!({}), &options)
}

async fn clubs_of(seasons: &Value, season: &str) -> Result<Vec<Value>, String> {
    let season = season_of(seasons, season, shared::today());
    let url = format!("{API}/v1/competitions/{LEAGUE}/seasons/{season}/teams?_limit=60");
    let data = shared::get(SERVICE, &url, Duration::from_secs(3600)).await?;
    let mut clubs: Vec<Value> = list(&data["data"]).iter().filter(|t| !id(&t["id"]).is_empty()).cloned().collect();
    if clubs.is_empty() {
        return Err("The Premier League lists no clubs for this season".into());
    }
    clubs.sort_by_key(|club| show(&club["name"]));
    Ok(clubs)
}

/// W, D or L for one club in a finished match.
fn outcome(game: &Value, club: &str) -> Option<(&'static str, &'static str)> {
    let (home, away) = (int(&game["homeTeam"]["score"])?, int(&game["awayTeam"]["score"])?);
    let balance = if id(&game["homeTeam"]["id"]) == club { home - away } else { away - home };
    Some(match balance.signum() {
        1 => ("W", "green"),
        0 => ("D", "yellow"),
        _ => ("L", "red"),
    })
}

/// Tags for the last matches, oldest first.
fn form(kind: &str, team: &Value) -> Option<Value> {
    let club = id(&team["id"]);
    let tags: Vec<Value> = list(&team["form"])
        .iter()
        .take(5)
        .rev()
        .filter_map(|game| outcome(game, &club))
        .map(|(text, color)| {
            ui::node(&format!("{kind}.Metadata.TagList.Item"), json!({"text": text, "color": color}), vec![])
        })
        .collect();
    (!tags.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": "Last matches"}), tags))
}

fn next_match(team: &Value) -> String {
    let next = &team["next"];
    if id(&next["matchId"]).is_empty() {
        return String::new();
    }
    let (home, away) = (&next["homeTeam"], &next["awayTeam"]);
    let (other, place) = if id(&home["id"]) == id(&team["id"]) { (away, "home") } else { (home, "away") };
    format!("{} ({place}), {}", self::team(other), starts(next))
}

/// What finishing in this position means.
fn prize(season: &Value, position: i64) -> String {
    let within = |positions: &Value| list(positions).iter().any(|p| int(p) == Some(position));
    if within(&season["relegation"]) {
        return "Relegation".into();
    }
    list(&season["qualification"]).iter().find(|q| within(&q["positions"])).map(|q| show(&q["label"])).unwrap_or_default()
}

fn record(part: &Value) -> String {
    let n = |key: &str| int(&part[key]).unwrap_or(0);
    if n("played") == 0 {
        return String::new();
    }
    format!("{} won, {} drawn, {} lost, {}:{} goals", n("won"), n("drawn"), n("lost"), n("goalsFor"), n("goalsAgainst"))
}

async fn table(state: &mut Value, screen: &Value, preferences: &Value, fresh: bool) -> Result<Value, String> {
    let seasons = seasons(false).await?;
    let current = season_of(&seasons, "", shared::today());
    let season = season_of(&seasons, ui::text(screen, "season"), shared::today());
    let base = format!("competitions/{LEAGUE}/seasons/{season}");
    let (standings, forms) = (format!("{API}/v5/{base}/standings"), format!("{API}/v1/{base}/teamform"));
    let (standings, forms) = tokio::join!(shared::get(SERVICE, &standings, age(fresh)), async {
        // Form belongs to the running season; the table is complete without it.
        match season == current {
            true => shared::get(SERVICE, &forms, age(fresh)).await.ok(),
            false => None,
        }
    });
    let standings = standings?;
    let forms = forms.unwrap_or_default();
    let config = list(&seasons["seasons"]).iter().find(|s| id(&s["seasonId"]) == season).cloned().unwrap_or(Value::Null);

    let mut view = ui::View::default();
    let dropdown = season_choice(&mut view, &seasons, &season);
    let common = vec![
        view.action("Open Table on premierleague.com", "open", format!("{SITE}/tables")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let favourite = id(&preferences["club"]);
    let mut rows = vec![];
    for entry in list(&standings["tables"]).iter().flat_map(|table| list(&table["entries"])).take(60) {
        let (club, all) = (&entry["team"], &entry["overall"]);
        let key = id(&club["id"]);
        if key.is_empty() {
            continue;
        }
        let n = |field: &str| int(&all[field]).unwrap_or(0);
        let (position, name) = (n("position"), show(&club["name"]));
        let moved = match int(&all["startingPosition"]).filter(|start| *start > 0).map(|start| start - position) {
            Some(up) if up > 0 => format!("↑{up}"),
            Some(down) if down < 0 => format!("↓{}", -down),
            _ => String::new(),
        };
        let mut actions = vec![
            view.action("Show Club", "push", json!({"v": "club", "id": key, "name": name, "season": season})),
            view.action("Show Fixtures", "push", json!({"v": "matches", "past": false, "by": "club", "club": key, "name": name})),
            view.action("Show Results", "push", json!({"v": "matches", "past": true, "by": "club", "club": key, "name": name})),
        ];
        actions.extend_from_slice(&common);
        let star = if key == favourite { "★".into() } else { String::new() };
        let row = shared::row(
            &format!("club-{key}"),
            &format!("{position}. {name}"),
            "",
            &badge(club),
            &[star, moved, format!("{} pts", n("points"))],
            &actions,
        );
        let kind = "List.Item.Detail";
        let team = list(&forms).iter().find(|team| id(&team["id"]) == key).unwrap_or(&Value::Null);
        let note: Vec<String> = list(&config["annotations"])
            .iter()
            .filter(|note| id(&note["teamId"]) == key)
            .map(|note| show(&note["comment"]))
            .collect();
        let mut detail = shared::labels(
            kind,
            &[
                ("Points", n("points").to_string()),
                ("Played", n("played").to_string()),
                ("Won", n("won").to_string()),
                ("Drawn", n("drawn").to_string()),
                ("Lost", n("lost").to_string()),
                ("Goals", format!("{}:{} ({:+})", n("goalsFor"), n("goalsAgainst"), n("goalsFor") - n("goalsAgainst"))),
                ("At home", record(&entry["home"])),
                ("Away", record(&entry["away"])),
                ("Place leads to", prize(&config, position)),
                ("Note", note.join(" ")),
                ("Next match", next_match(team)),
            ],
        );
        detail.extend(form(kind, team));
        rows.push(shared::keywords(
            shared::with_detail(row, detail),
            &[show(&club["shortName"]), show(&club["abbr"])],
        ));
    }
    if rows.is_empty() {
        let text = "There is no table for this season yet.";
        return Ok(shared::notice(state, view, "Premier League Table", text, &common, Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": common}),
        rows,
    );
    // The feed says when a match counts towards the table right now.
    let live = standings["live"] == true && season == current;
    Ok(shared::finish(state, view, "Premier League Table", root, live.then_some(LIST_POLL)))
}

async fn clubs(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let seasons = seasons(fresh).await?;
    let season = season_of(&seasons, ui::text(screen, "season"), shared::today());
    let clubs = clubs_of(&seasons, &season).await?;
    let mut view = ui::View::default();
    let dropdown = season_choice(&mut view, &seasons, &season);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let cells = clubs
        .iter()
        .map(|club| {
            let (key, name) = (id(&club["id"]), show(&club["name"]));
            let actions = vec![
                view.action("Show Club", "push", json!({"v": "club", "id": key, "name": name, "season": season})),
                view.action("Show Squad", "push", json!({"v": "squad", "id": key, "name": name, "season": season})),
                view.action("Open on premierleague.com", "open", club_url(&key, &name)),
                refresh.clone(),
            ];
            let props = json!({
                "id": format!("club-{key}"), "title": name, "subtitle": show(&club["stadium"]["name"]),
                "content": badge(club), "keywords": [show(&club["shortName"]), show(&club["abbr"]), show(&club["stadium"]["city"])],
                "actionIds": actions,
            });
            ui::node("Grid.Item", props, vec![])
        })
        .collect();
    let root = ui::node(
        "Grid",
        json!({"columns": 5, "inset": "lg", "searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        cells,
    );
    Ok(shared::finish(state, view, "Clubs", root, None))
}

/// The feed stores social profiles as a name with tracking parameters behind it.
fn social(site: &str, raw: &Value) -> Option<String> {
    let handle = show(raw).split(['?', '/']).next().unwrap_or_default().trim_start_matches('@').to_owned();
    let valid = !handle.is_empty() && handle.len() <= 60 && handle.bytes().all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b));
    valid.then(|| format!("{site}{handle}"))
}

async fn club(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let seasons = seasons(false).await?;
    let current = season_of(&seasons, "", shared::today());
    let season = season_of(&seasons, ui::text(screen, "season"), shared::today());
    let meta = format!("{API}/v1/metadata/SDP_FOOTBALL_TEAM/{key}");
    let forms = format!("{API}/v1/competitions/{LEAGUE}/seasons/{current}/teamform");
    let (clubs, meta, forms) = tokio::join!(
        clubs_of(&seasons, &season),
        shared::get(SERVICE, &meta, if fresh { shared::FRESH } else { RARELY }),
        shared::get(SERVICE, &forms, age(fresh)),
    );
    // The club list is the page; background and form may be missing.
    let clubs = clubs?;
    let (meta, forms) = (meta.unwrap_or_default(), forms.unwrap_or_default());
    let club = clubs.iter().find(|club| id(&club["id"]) == key).unwrap_or(&Value::Null);
    let team = list(&forms).iter().find(|team| id(&team["id"]) == key).unwrap_or(&Value::Null);
    let (name, meta) = (first(&[show(&club["name"]), show(&screen["name"]), "Club".into()]), &meta["metadata"]);

    let mut markdown = format!("# {}\n", ui::escape_markdown(&name));
    let recent: Vec<String> = list(&team["form"])
        .iter()
        .take(5)
        .map(|game| {
            let letter = outcome(game, &key).map_or("", |(letter, _)| letter);
            format!("- **{letter}** {}, {}", ui::escape_markdown(&versus(game)), ui::escape_markdown(&starts(game)))
        })
        .collect();
    if !recent.is_empty() {
        markdown.push_str(&format!("\n## Last matches\n\n{}\n", recent.join("\n")));
    }
    let next = next_match(team);
    if !next.is_empty() {
        markdown.push_str(&format!("\n## Next match\n\n{}\n", ui::escape_markdown(&next)));
    }

    let mut view = ui::View::default();
    let list_of = |past: bool| json!({"v": "matches", "past": past, "by": "club", "club": key, "name": name});
    let mut actions = vec![
        view.action("Show Squad", "push", json!({"v": "squad", "id": key, "name": name, "season": season})),
        view.action("Show Results", "push", list_of(true)),
        view.action("Show Fixtures", "push", list_of(false)),
        view.action("Open on premierleague.com", "open", club_url(&key, &name)),
    ];
    for (title, link) in [
        ("Open Club Website", web::safe_link(ui::text(meta, "club_website"))),
        ("Open Instagram", social("https://www.instagram.com/", &meta["club_instagram_handle"])),
        ("Open X", social("https://x.com/", &meta["club_x_handle"])),
        ("Open TikTok", social("https://www.tiktok.com/@", &meta["club_tiktok_handle"])),
    ] {
        actions.extend(link.map(|link| view.action(title, "open", link)));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let stadium = &club["stadium"];
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Founded", show(&meta["club_established"])),
            ("Stadium", first(&[show(&stadium["name"]), show(&meta["club_stadium"])])),
            ("City", show(&stadium["city"])),
            ("Capacity", int(&stadium["capacity"]).filter(|n| *n > 0).map(grouped).unwrap_or_default()),
        ],
    );
    rows.extend(form("Detail", team));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    Ok(shared::finish(state, view, &name, root, None))
}

// ---- Players ----

async fn squad(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let seasons = seasons(false).await?;
    let season = season_of(&seasons, ui::text(screen, "season"), shared::today());
    let url = format!("{API}/v2/competitions/{LEAGUE}/seasons/{season}/teams/{key}/squad");
    let data = shared::get(SERVICE, &url, age(fresh)).await?;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut groups: BTreeMap<usize, (String, Vec<Value>)> = BTreeMap::new();
    for player in list(&data["players"]).iter().take(150) {
        let key = id(&player["id"]);
        if key.is_empty() {
            continue;
        }
        let (name, position) = (person(player), first(&[show(&player["position"]), "Other".into()]));
        let order = ["Goalkeeper", "Defender", "Midfielder", "Forward"].iter().position(|p| *p == position).unwrap_or(9);
        let actions = vec![
            view.action("Show Player", "push", json!({"v": "player", "id": key, "name": name, "season": season})),
            view.action("Open on premierleague.com", "open", player_url(&key, &name)),
            refresh.clone(),
        ];
        let number = int(&player["shirtNum"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
        let row = shared::row(
            &format!("player-{key}"),
            &name,
            &show(&player["country"]["country"]),
            &photo(&key),
            &[if player["loan"] == 1 { "On loan".into() } else { String::new() }, number],
            &actions,
        );
        groups.entry(order).or_insert_with(|| (format!("{position}s"), vec![])).1.push(row);
    }
    let title = format!("{} Squad", show(&screen["name"]));
    if groups.is_empty() {
        return Ok(shared::notice(state, view, &title, "No squad is listed for this season.", &[refresh], None));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter players", "actionIds": [refresh]}),
        groups.into_values().map(|(title, rows)| ui::section(&title, rows)).collect(),
    );
    Ok(shared::finish(state, view, title.trim(), root, None))
}

async fn players(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    let mut view = ui::View::default();
    if query.chars().count() < 3 {
        let actions = [view.action("Open Player List on premierleague.com", "open", format!("{SITE}/players"))];
        let text = "Type at least three letters of a name.";
        return Ok(shared::notice(state, view, "Search Players", text, &actions, None));
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    let url = url::Url::parse_with_params(
        &format!("{CONTENT}/search/v2/premierleague?fullObjectResponse=true&fields=first_name,last_name&lang=en&size=20&type=SDP_FOOTBALL_PLAYER"),
        [("terms", &query)],
    )
    .map_err(|_| "That name cannot be searched")?;
    let data = shared::get(SERVICE, url.as_str(), age(fresh)).await?;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = list(&data["hits"])
        .iter()
        .filter_map(|hit| {
            let (key, more) = (id(&hit["data"]["objectSid"]), &hit["data"]["otherFields"]);
            if key.is_empty() {
                return None;
            }
            let name = first(&[show(&more["knownName"]), show(&hit["data"]["title"]), "Unknown".into()]);
            let actions = vec![
                view.action("Show Player", "push", json!({"v": "player", "id": key, "name": name})),
                view.action("Open on premierleague.com", "open", player_url(&key, &name)),
                refresh.clone(),
            ];
            let club = show(&more["teamName"]);
            Some(shared::row(&format!("player-{key}"), &name, &club, &photo(&key), &[show(&more["position"])], &actions))
        })
        .collect();
    if rows.is_empty() {
        let text = format!("No Premier League player matches “{query}”.");
        return Ok(shared::notice(state, view, "No players found", &text, &[refresh], None));
    }
    let root = ui::node(
        "List",
        json!({"filtering": false, "__hasServerSearch": true, "searchText": screen["q"],
            "searchBarPlaceholder": "Search players by name", "actionIds": [refresh]}),
        rows,
    );
    Ok(shared::finish(state, view, "Players", root, None))
}

const STATS: [(&str, &[(&str, &str)]); 4] = [
    ("Playing", &[("Appearances", "appearances"), ("Starts", "starts"), ("Minutes", "timePlayed"), ("Clean sheets", "cleanSheets"), ("Goals conceded", "goalsConceded"), ("Saves", "savesMade")]),
    ("Attack", &[("Goals", "goals"), ("Expected goals", "expectedGoals"), ("Assists", "goalAssists"), ("Expected assists", "expectedAssists"), ("Shots", "totalShots"), ("Shots on target", "shotsOnTargetIncGoals"), ("Touches in the box", "totalTouchesInOppositionBox"), ("Offsides", "offsides")]),
    ("Defence", &[("Tackles", "totalTackles"), ("Interceptions", "interceptions"), ("Blocked shots", "blockedShots"), ("Duels won", "duelsWon"), ("Aerial duels won", "aerialDuelsWon"), ("Own goals", "ownGoalScored")]),
    ("Discipline", &[("Fouls", "totalFoulsConceded"), ("Yellow cards", "yellowCards"), ("Red cards", "totalRedCards")]),
];

fn number(value: &Value) -> Option<String> {
    let number = value.as_f64().filter(|n| n.is_finite())?;
    Some(if number.fract() == 0.0 { format!("{number:.0}") } else { format!("{number:.2}") })
}

/// "150 of 200 (75%)".
fn share(stats: &Value, good: &str, bad: &str) -> String {
    match (stats[good].as_f64(), stats[bad].as_f64()) {
        (Some(good), Some(bad)) if good + bad >= 1.0 => {
            format!("{good:.0} of {:.0} ({:.0}%)", good + bad, 100.0 * good / (good + bad))
        }
        _ => String::new(),
    }
}

fn statistics(stats: &Value) -> String {
    let mut out = String::new();
    for (group, fields) in STATS {
        let mut lines: Vec<String> = fields
            .iter()
            .filter_map(|(label, key)| Some(format!("- {label}: **{}**", number(&stats[*key])?)))
            .collect();
        if group == "Attack" {
            for (label, good, bad) in [
                ("Short passes completed", "successfulShortPasses", "unsuccessfulShortPasses"),
                ("Long passes completed", "successfulLongPasses", "unsuccessfulLongPasses"),
                ("Dribbles completed", "successfulDribbles", "unsuccessfulDribbles"),
            ] {
                let text = share(stats, good, bad);
                if !text.is_empty() {
                    lines.push(format!("- {label}: **{text}**"));
                }
            }
        }
        if !lines.is_empty() {
            out.push_str(&format!("\n### {group}\n\n{}\n", lines.join("\n")));
        }
    }
    out
}

fn calendar_day(raw: &Value) -> Option<NaiveDate> {
    show(raw).get(..10)?.parse().ok()
}

async fn player(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let seasons = seasons(false).await?;
    let season = season_of(&seasons, ui::text(screen, "season"), shared::today());
    let base = format!("competitions/{LEAGUE}/seasons/{season}");
    let (info, stats) = (format!("{API}/v1/{base}/playerinfo/{key}"), format!("{API}/v2/{base}/players/{key}/stats"));
    let (info, stats) = tokio::join!(shared::get(SERVICE, &info, age(fresh)), shared::get(SERVICE, &stats, age(fresh)));
    // Someone who did not play in this season has no profile for it. That is an answer;
    // no connection at all is not.
    if let (Err(reason), Err(_)) = (&info, &stats) {
        if !reason.contains("find") {
            return Err(reason.clone());
        }
    }
    let (info, stats) = (info.unwrap_or_default(), stats.unwrap_or_default());
    let label = list(&seasons["seasons"]).iter().find(|s| id(&s["seasonId"]) == season).map(|s| show(&s["label"])).unwrap_or_default();
    let name = match person(&info) {
        name if name == "Unknown" => first(&[show(&screen["name"]), show(&stats["player"]["name"]), name]),
        name => name,
    };
    let numbers = statistics(&stats["stats"]);
    let numbers = if numbers.is_empty() { "\nNo league statistics for this season.\n".into() } else { numbers };
    let markdown = format!("# {}\n\n## Season {}\n{numbers}", ui::escape_markdown(&name), ui::escape_markdown(&label));

    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open on premierleague.com", "open", player_url(&key, &name))];
    let team = &info["currentTeam"];
    let club = id(&team["id"]);
    if !club.is_empty() {
        actions.push(view.action("Show Club", "push", json!({"v": "club", "id": club, "name": show(&team["name"])})));
    }
    // The season before, as long as the league keeps numbers for it.
    let all: Vec<String> = list(&seasons["seasons"]).iter().map(|s| id(&s["seasonId"])).collect();
    let year = season.parse::<i32>().unwrap_or(0);
    for (title, other) in [("Show Previous Season", year - 1), ("Show Next Season", year + 1)] {
        if all.contains(&other.to_string()) {
            actions.push(view.action(title, "set", json!({"season": other.to_string()})));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let born = calendar_day(&info["dates"]["birth"]);
    let today = shared::today();
    let birth = born.map(|born| match today.years_since(born) {
        Some(age) => format!("{} (age {age})", born.format("%-d %b %Y")),
        None => born.format("%-d %b %Y").to_string(),
    });
    let country = show(&info["country"]["country"]);
    let origin = show(&info["countryOfBirth"]);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node(
        "Detail.Metadata",
        json!({}),
        shared::labels(
            "Detail",
            &[
                ("Club", show(&team["name"])),
                ("Position", first(&[show(&info["position"]), show(&stats["player"]["position"])])),
                ("Shirt number", int(&info["shirtNum"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()),
                ("Country", country.clone()),
                ("Born in", if origin == country { String::new() } else { origin }),
                ("Born", birth.unwrap_or_default()),
                ("Height", int(&info["height"]).filter(|n| *n > 0).map(|n| format!("{n} cm")).unwrap_or_default()),
                ("Weight", int(&info["weight"]).filter(|n| *n > 0).map(|n| format!("{n} kg")).unwrap_or_default()),
                ("Preferred foot", show(&info["preferredFoot"])),
                ("Joined", calendar_day(&info["dates"]["joinedClub"]).map(|d| d.format("%-d %b %Y").to_string()).unwrap_or_default()),
            ],
        ),
    );
    Ok(shared::finish(state, view, &name, root, None))
}

// ---- Awards ----

/// Name of an award and whether it is given once a season.
fn award_name(code: &str) -> (String, bool) {
    let (name, yearly) = match code {
        "POTM" => ("Player of the Month", false),
        "GOTM" => ("Goal of the Month", false),
        "SOTM" => ("Save of the Month", false),
        "MOTM" => ("Manager of the Month", false),
        "POTS" => ("Player of the Season", true),
        "YPOTS" => ("Young Player of the Season", true),
        "GOTS" => ("Goal of the Season", true),
        "SOTS" => ("Save of the Season", true),
        "MOTS" => ("Manager of the Season", true),
        "GB" => ("Golden Boot", true),
        "GG" => ("Golden Glove", true),
        "PM" => ("Playmaker of the Season", true),
        "GCOTS" => ("Game Changer of the Season", true),
        "MICOTS" => ("Most Improbable Comeback", true),
        "MPGOTS" => ("Most Powerful Goal", true),
        other => return (first(&[ui::clean_line(other, 60), "Award".into()]), other.ends_with('S')),
    };
    (name.into(), yearly)
}

/// A key that sorts months and "August 2025", from "2025-8".
fn award_month(raw: &str) -> Option<(NaiveDate, String)> {
    let mut parts = raw.split('-');
    let date = NaiveDate::from_ymd_opt(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, 1)?;
    Some((date, date.format("%B %Y").to_string()))
}

async fn awards(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let seasons = seasons(false).await?;
    let season = season_of(&seasons, ui::text(screen, "season"), shared::today());
    let url = format!("{API}/v1/competitions/{LEAGUE}/seasons/{season}/awards");
    let data = shared::get(SERVICE, &url, age(fresh)).await?;
    let mut view = ui::View::default();
    let dropdown = season_choice(&mut view, &seasons, &season);
    let common = vec![
        view.action("Open Awards on premierleague.com", "open", format!("{SITE}/awards")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut yearly = vec![];
    let mut months: BTreeMap<std::cmp::Reverse<NaiveDate>, (String, Vec<Value>)> = BTreeMap::new();
    for (group, is_player) in [("player_awards", true), ("manager_awards", false)] {
        for (index, award) in list(&data[group]).iter().enumerate().take(150) {
            let (title, once) = award_name(ui::text(award, "type"));
            let (key, name) = (id(&award["id"]), person(award));
            let mut actions = vec![];
            // Managers have no page in this feed.
            if is_player && !key.is_empty() {
                actions.push(view.action("Show Player", "push", json!({"v": "player", "id": key, "name": name, "season": season})));
            }
            actions.extend_from_slice(&common);
            let icon = if is_player && !key.is_empty() { photo(&key) } else { badge(&award["currentTeam"]) };
            let row = shared::row(&format!("{group}-{index}"), &name, &title, &icon, &[team_name(&award["currentTeam"])], &actions);
            match award_month(ui::text(award, "date")) {
                Some((date, label)) if !once => {
                    months.entry(std::cmp::Reverse(date)).or_insert_with(|| (label, vec![])).1.push(row);
                }
                _ => yearly.push(row),
            }
        }
    }
    let mut sections = vec![];
    if !yearly.is_empty() {
        sections.push(ui::section("Season awards", yearly));
    }
    sections.extend(months.into_values().map(|(title, rows)| ui::section(&title, rows)));
    if sections.is_empty() {
        let text = "No awards have been published for this season. Choose another one in the menu.";
        return Ok(shared::notice(state, view, "Awards", text, &common, Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter by name, award or club", "searchBarAccessory": dropdown, "actionIds": common}),
        sections,
    );
    Ok(shared::finish(state, view, "Awards", root, None))
}

fn team_name(team: &Value) -> String {
    first(&[show(&team["shortName"]), show(&team["name"])])
}

// ---- Command ----

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let by = if preferences["filter"] == "club" { "club" } else { "competition" };
    let root = match command {
        "table" => json!({"v": "table", "season": ""}),
        "match" | "fixture" => {
            json!({"v": "matches", "past": command == "match", "by": by, "club": match by {
                "club" => preferences["club"].as_str().filter(|club| *club != "all").unwrap_or_default(),
                _ => "",
            }})
        }
        "club" => json!({"v": "clubs", "season": ""}),
        "player" => json!({"v": "players", "q": ""}),
        "award" => json!({"v": "awards", "season": ""}),
        _ => return Err("Unknown command".into()),
    };
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(..) => (false, false),
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "table" => table(state, &screen, preferences, fresh).await,
        "matches" => matches(state, &screen, fresh).await,
        "match" => game(state, &screen, fresh).await,
        "commentary" => commentary(state, &screen, fresh).await,
        "lineups" => lineups(state, &screen, fresh).await,
        "report" => report(state, &screen, fresh).await,
        "clubs" => clubs(state, &screen, fresh).await,
        "club" => club(state, &screen, fresh).await,
        "squad" => squad(state, &screen, fresh).await,
        "players" => players(state, &screen, fresh).await,
        "player" => player(state, &screen, fresh).await,
        _ => awards(state, &screen, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| {
        shared::failed(state, auto, "Could not load the Premier League", &reason, SITE)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        shared::utc(text).unwrap()
    }

    #[test]
    fn english_clock_time_becomes_utc() {
        let time = |kickoff: &str, zone: &str| {
            super::kickoff(&json!({"kickoff": kickoff, "kickoffTimezone": zone})).map(|t| t.to_rfc3339())
        };
        assert_eq!(time("2026-12-26 12:30:00", "GMT").as_deref(), Some("2026-12-26T12:30:00+00:00"));
        assert_eq!(time("2026-08-22 12:30:00", "BST").as_deref(), Some("2026-08-22T11:30:00+00:00"));
        assert_eq!(time("2026-08-22 12:30:00", "").as_deref(), Some("2026-08-22T11:30:00+00:00"));
        assert_eq!(time("2026-10-25 12:30:00", "").as_deref(), Some("2026-10-25T12:30:00+00:00"));
        assert_eq!(time("soon", "GMT"), None);
        assert_eq!(london(at("2026-07-01T10:20:00Z")), "2026-07-01%2011:00:00");
    }

    #[test]
    fn every_match_state_has_words() {
        let now = at("2026-12-26T14:00:00Z");
        for (period, result, phase, label) in [
            ("PreMatch", "", Phase::Upcoming, ""),
            ("FirstHalf", "", Phase::Live, "First half 23'"),
            ("HalfTime", "", Phase::Live, "Half-time"),
            ("SecondHalf", "", Phase::Live, "Second half 23'"),
            ("FullTime90", "", Phase::Live, "Extra time next"),
            ("ExtraFirstHalf", "", Phase::Live, "Extra time 23'"),
            ("ExtraHalfTime", "", Phase::Live, "Extra time, break"),
            ("ShootOut", "", Phase::Live, "Penalties"),
            ("L", "", Phase::Live, "Live 23'"),
            ("FullTime", "NormalResult", Phase::Finished, "Full time"),
            ("FullTime", "AfterExtraTime", Phase::Finished, "After extra time"),
            ("FullTime", "PenaltyShootout", Phase::Finished, "After penalties"),
            ("Postponed", "", Phase::Off, "Postponed"),
            ("PreMatch", "Postponed", Phase::Off, "Postponed"),
            ("Abandoned", "", Phase::Off, "Abandoned"),
            ("Cancelled", "", Phase::Off, "Cancelled"),
        ] {
            let game = json!({"period": period, "resultType": result, "clock": "23",
                "kickoff": "2026-12-26 12:30:00", "kickoffTimezone": "GMT"});
            assert_eq!(status(&game, now), (phase, label.to_owned()), "{period} {result}");
        }
        let stuck = json!({"period": "SecondHalf", "kickoff": "2026-12-20 12:30:00", "kickoffTimezone": "GMT"});
        assert_eq!(status(&stuck, now).0, Phase::Finished);
    }

    #[test]
    fn scores_name_the_shoot_out() {
        let mut game = json!({"homeTeam": {"shortName": "Кайрат ⚽", "score": 1}, "awayTeam": {"name": "B", "score": 1}});
        assert_eq!(versus(&game), "Кайрат ⚽ 1–1 B");
        game["homePenaltyScore"] = json!(2);
        game["awayPenaltyScore"] = json!(4);
        assert_eq!(score(&game), "1–1 (2–4 pens)");
        assert_eq!(versus(&json!({})), "To be decided – To be decided");
    }

    #[test]
    fn added_time_is_written_as_such() {
        let minute = |period: &str, time: &str| event_minute(&json!({"period": period, "time": time})).1;
        assert_eq!(minute("FirstHalf", "49"), "45+4'");
        assert_eq!(minute("SecondHalf", "49"), "49'");
        assert_eq!(minute("SecondHalf", "95"), "90+5'");
        assert!(event_minute(&json!({"period": "FirstHalf", "time": "49"})).0 < event_minute(&json!({"period": "SecondHalf", "time": "46"})).0);
    }

    #[test]
    fn reports_lose_their_markup() {
        let html = "<script>var a = '<p>no</p>';</script><div><p>A &amp; B&nbsp;won 3-1.</p><p><strong>After</strong></p>\
            <ul><li>one <a href=\"x\">link</a></li></ul><p>*x* &#8217;&bogus; &lt;b&gt;";
        assert_eq!(article(html), "A \\& B won 3\\-1\\.\n\n## After\n\n- one link\n\n\\*x\\* ’\\&bogus; \\<b\\>\n\n");
        assert_eq!(article(""), "");
        assert_eq!(article("<p unfinished"), "");
    }

    #[test]
    fn the_season_changes_in_july() {
        let date = |text: &str| text.parse().unwrap();
        assert_eq!(expected_season(date("2027-06-30")), 2026);
        assert_eq!(expected_season(date("2027-07-01")), 2027);
        let seasons = json!({"seasons": [{"seasonId": "2026"}, {"seasonId": "2025"}]});
        assert_eq!(season_of(&seasons, "", date("2027-07-01")), "2026");
        assert_eq!(season_of(&seasons, "", date("2026-03-01")), "2025");
        assert_eq!(season_of(&seasons, "2025", date("2026-12-01")), "2025");
        assert_eq!(season_of(&seasons, "../x", date("2026-12-01")), "2026");
    }

    #[test]
    fn handles_lose_their_tracking() {
        assert_eq!(social("https://x.com/", &json!("arsenal?utm=1")).as_deref(), Some("https://x.com/arsenal"));
        assert_eq!(social("https://t/@", &json!("@arsenal?utm=1")).as_deref(), Some("https://t/@arsenal"));
        assert_eq!(social("https://x.com/", &json!("a b")), None);
        assert_eq!(social("https://x.com/", &json!(null)), None);
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!(grouped(60704), "60 704");
        assert_eq!(grouped(999), "999");
        assert_eq!(number(&json!(12.0)).as_deref(), Some("12"));
        assert_eq!(number(&json!(3.6179)).as_deref(), Some("3.62"));
        assert_eq!(share(&json!({"a": 3.0, "b": 1.0}), "a", "b"), "3 of 4 (75%)");
        assert_eq!(share(&json!({"a": 0.0, "b": 0.0}), "a", "b"), "");
    }

    #[test]
    fn unknown_awards_keep_their_code() {
        assert_eq!(award_name("XYZOTS"), ("XYZOTS".into(), true));
        assert_eq!(award_month("2025-8").unwrap().1, "August 2025");
        assert!(award_month("2025-13").is_none() && award_month("").is_none());
    }
}
