//! Bundesliga: tables and matches from the public pages of bundesliga.com, clubs and players
//! from the league's data service with the key from the settings.
use crate::shared::{self, age, first, id, int, list, show, Step};
use chrono::{DateTime, Datelike, Utc};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "The Bundesliga website";
const SITE: &str = "https://www.bundesliga.com/en";
const TICKER: &str = "https://webview.bundesliga.com/en/liveticker";
const API: &str = "https://wapp.bapi.bundesliga.com";
const PAGE_LIMIT: usize = 12 * 1024 * 1024;
const MATCHDAYS: i64 = 34;
const NO_KEY: &str = "The Bundesliga data service did not accept the API key. Check it in the extension settings.";
const LEAGUES: [(&str, &str); 2] = [("bundesliga", "Bundesliga"), ("2bundesliga", "2. Bundesliga")];

// ---- Pages and service ----

/// Reads the page state and takes the last entry whose key contains `wanted`.
fn state_entry(page: &[u8], tag: &str, wanted: &str) -> Result<Value, String> {
    let changed = "bundesliga.com shows no data for this page. If this stays, check Application State ID in the extension settings.";
    let raw = shared::embedded(page, tag).ok_or(changed)?;
    let state: Value = serde_json::from_str(raw)
        // Pages used to write quotes in their own way.
        .or_else(|_| serde_json::from_str(&raw.replace("&q;", "\"").replace("&s;", "'")))
        .map_err(|_| changed)?;
    let entries = state.as_object().ok_or(changed)?;
    entries.iter().filter(|(key, _)| key.contains(wanted)).map(|(_, value)| value.clone()).next_back().ok_or_else(|| changed.into())
}

async fn page(url: &str, tag: &str, wanted: &'static str, max_age: Duration) -> Result<Arc<Value>, String> {
    let tag = match id(&json!(tag)) {
        tag if tag.is_empty() => "ng-state".to_owned(),
        tag => tag,
    };
    shared::cached(&format!("{url}#{tag}"), max_age, async {
        let reply = shared::send(SERVICE, web::Request::get(url).follow().limit(PAGE_LIMIT).timeout(20)).await?;
        tokio::task::spawn_blocking(move || state_entry(&reply.body, &tag, wanted))
            .await
            .map_err(|_| "The page could not be read".to_owned())?
    })
    .await
}

async fn api(key: &str, path: &str, max_age: Duration) -> Result<Arc<Value>, String> {
    let key = key.trim();
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(NO_KEY.into());
    }
    let url = format!("{API}/{path}");
    shared::cached(&url, max_age, async {
        let reply = web::Request::get(&url).header("x-api-key", key).send().await?;
        match reply.status {
            401 | 403 => Err(NO_KEY.into()),
            404 => Err("The Bundesliga data service has no such entry".into()),
            _ => reply.success()?.json(),
        }
    })
    .await
}

// ---- Shared parts ----

fn league(screen: &Value) -> &'static (&'static str, &'static str) {
    let wanted = ui::text(screen, "comp");
    LEAGUES.iter().find(|(key, _)| *key == wanted).unwrap_or(&LEAGUES[0])
}

fn league_choice(view: &mut ui::View, selected: &str) -> Value {
    let action = view.callback("set", json!({"$key": "comp", "$save": "league", "day": 0}));
    let options = LEAGUES.iter().map(|(key, title)| ui::node("List.Dropdown.Item", json!({"value": key, "title": title}), vec![]));
    ui::node("List.Dropdown", json!({"tooltip": "League", "value": selected, "actionId": action}), options.collect())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Upcoming,
    Live,
    Finished,
    Off,
}

fn phase(game: &Value) -> (Phase, String) {
    let status = ui::text(game, "matchStatus").to_ascii_uppercase();
    match status.as_str() {
        _ if status.contains("FINAL") => (Phase::Finished, "Full time".into()),
        "HALF" | "HALF_TIME" => (Phase::Live, "Half-time".into()),
        _ if status.contains("HALF") => {
            let (minute, extra) = (int(&game["minuteOfPlay"]["minute"]), int(&game["minuteOfPlay"]["injuryTime"]));
            let label = match (minute, extra) {
                (Some(minute), Some(extra)) if extra > 0 => format!("Live {minute}+{extra}'"),
                (Some(minute), _) => format!("Live {minute}'"),
                _ => "Live".into(),
            };
            (Phase::Live, label)
        }
        _ if ["POSTPONED", "ABANDONED", "CANCELLED", "SUSPENDED"].contains(&status.as_str()) => {
            (Phase::Off, shared::capital(&status.to_lowercase()))
        }
        _ => (Phase::Upcoming, String::new()),
    }
}

fn versus(game: &Value) -> String {
    let name = |side: &str| first(&[show(&game["teams"][side]["nameShort"]), show(&game["teams"][side]["nameFull"]), "To be decided".into()]);
    let score = |side: &str| int(&game["score"][side]["live"]).or_else(|| int(&game["score"][side]["fulltime"]));
    match (phase(game).0, score("home"), score("away")) {
        (Phase::Live | Phase::Finished, Some(h), Some(a)) => format!("{} {h}–{a} {}", name("home"), name("away")),
        _ => format!("{} – {}", name("home"), name("away")),
    }
}

fn start(game: &Value) -> Option<DateTime<Utc>> {
    shared::utc(ui::text(game, "plannedKickOff"))
}

/// A season starts in summer. Its matches tell which one the website shows.
fn season_of(games: &[Value]) -> String {
    let date = games.iter().find_map(start).map(|t| t.date_naive()).unwrap_or_else(shared::today);
    let year = if date.month() >= 7 { date.year() } else { date.year() - 1 };
    format!("{year}-{}", year + 1)
}

// ---- Table ----

async fn table(state: &mut Value, screen: &Value, tag: &str, club: &str, fresh: bool) -> Result<Value, String> {
    let (league, name) = league(screen);
    let url = format!("{SITE}/{league}/table");
    let data = page(&url, tag, "liveTable", age(fresh)).await?;
    let mut view = ui::View::default();
    let dropdown = league_choice(&mut view, league);
    let common = [view.action("Open Table in Browser", "open", url), view.action("Refresh", "refresh", Value::Null)];
    let rows: Vec<Value> = list(&data["entries"])
        .iter()
        .take(60)
        .enumerate()
        .map(|(index, row)| {
            let team = &row["club"];
            let n = |key: &str| int(&row[key]).unwrap_or(0);
            let key = first(&[id(&team["id"]), id(&team["dflDatalibraryClubId"])]);
            let mut actions = vec![];
            if !key.is_empty() {
                actions.push(view.action("Show Club", "push", json!({"v": "club", "comp": league, "id": key})));
                actions.push(view.action("Show Squad", "push", json!({"v": "squad", "id": key, "name": show(&team["nameFull"])})));
            }
            actions.extend_from_slice(&common);
            let zone = list(&data["qualifications"]).iter().find(|q| q["id"] == row["qualification"]);
            let trend = match ui::text(row, "tendency") {
                "UP" => "▲",
                "DOWN" => "▼",
                _ => "",
            };
            let star = if !key.is_empty() && key == club { " ★" } else { "" };
            shared::row(
                &format!("row-{index}"),
                &format!("{}. {}{star}", n("rank"), show(&team["nameFull"])),
                &format!("{} won, {} drawn, {} lost", n("wins"), n("draws"), n("losses")),
                &shared::picture(&team["logoUrl"]),
                &[
                    trend.into(),
                    zone.map(|q| show(&q["title"])).unwrap_or_default(),
                    format!("{} played", n("gamesPlayed")),
                    format!("{}:{} ({:+})", n("goalsScored"), n("goalsAgainst"), n("goalDifference")),
                    format!("{} pts", n("points")),
                ],
                &actions,
            )
        })
        .collect();
    if rows.is_empty() {
        return Ok(shared::notice(state, view, name, "There is no table yet.", &common, Some(dropdown)));
    }
    let matchday = show(&data["matchday"]["name"]);
    let title = if matchday.is_empty() { format!("{name} Table") } else { format!("{name} Table, Matchday {matchday}") };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": common}), rows);
    Ok(shared::finish(state, view, &title, root))
}

// ---- Matches ----

async fn matchday(league: &str, day: i64, tag: &str, max_age: Duration) -> Result<Arc<Value>, String> {
    let current = format!("{SITE}/{league}/matchday");
    if day == 0 {
        return page(&current, tag, "matchesmatchday", max_age).await;
    }
    // The address needs the season, which the current matchday knows.
    let now = page(&current, tag, "matchesmatchday", max_age.max(shared::RECENT)).await?;
    if list(&now).first().is_some_and(|game| int(&game["matchday"]) == Some(day)) && !max_age.is_zero() {
        return Ok(now);
    }
    page(&format!("{current}/{}/{day}", season_of(list(&now))), tag, "matchesmatchday", max_age).await
}

fn ticker(game: &Value) -> Option<String> {
    let part = |key: &str| Some(id(&game[key])).filter(|part| !part.is_empty());
    Some(format!(
        "{TICKER}/{}/{}/{}/{}",
        part("dflDatalibraryCompetitionId")?,
        part("dflDatalibrarySeasonId")?,
        part("dflDatalibraryMatchdayId")?,
        part("dflDatalibraryMatchId")?
    ))
}

fn website(league: &str, season: &str, day: i64, game: &Value) -> String {
    match id(&game["slugs"]["slugLong"]) {
        slug if slug.is_empty() => format!("{SITE}/{league}/matchday/{season}/{day}"),
        slug => format!("{SITE}/{league}/matchday/{season}/{day}/{slug}"),
    }
}

async fn results(state: &mut Value, screen: &Value, settings: (&str, &str), fresh: bool) -> Result<Value, String> {
    let ((tag, key), (league, name)) = (settings, league(screen));
    let asked = int(&screen["day"]).unwrap_or(0).clamp(0, MATCHDAYS);
    let data = matchday(league, asked, tag, age(fresh)).await?;
    let mut games = list(&data).to_vec();
    let day = games.first().and_then(|game| int(&game["matchday"])).unwrap_or(asked);
    let season = season_of(&games);
    let mut view = ui::View::default();
    let dropdown = league_choice(&mut view, league);
    let mut common = vec![];
    if day < MATCHDAYS {
        common.push(view.action("Next Matchday", "set", json!({"day": day + 1})));
    }
    if day > 1 {
        common.push(view.action("Previous Matchday", "set", json!({"day": day - 1})));
    }
    common.push(view.action("Choose Matchday", "push", json!({"v": "days", "day": day})));
    if asked != 0 {
        common.push(view.action("Show Current Matchday", "set", json!({"day": 0})));
    }
    common.push(view.action("Refresh", "refresh", Value::Null));
    let title = format!("{name}, Matchday {day}");
    if games.is_empty() {
        return Ok(shared::notice(state, view, &title, "The website lists no matches for this matchday.", &common, Some(dropdown)));
    }
    // Who shows a match on television is an extra; the list also works without it.
    let place = [id(&games[0]["dflDatalibraryCompetitionId"]), id(&games[0]["dflDatalibraryMatchdayId"])];
    let stations = match place.iter().any(String::is_empty) {
        true => Arc::new(Value::Null),
        false => api(key, &format!("broadcasts/{}/{}", place[0], place[1]), Duration::from_secs(600)).await.unwrap_or_default(),
    };
    games.sort_by_key(|game| (start(game).map(|t| t.timestamp()).unwrap_or(i64::MAX), int(&game["seasonOrder"])));
    let mut live = false;
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (index, game) in games.iter().take(40).enumerate() {
        let (phase, label) = phase(game);
        live |= phase == Phase::Live;
        let mut actions = vec![];
        if let Some(url) = ticker(game) {
            actions.push(view.action("Show Match", "push", json!({"v": "match", "url": url, "web": website(league, &season, day, game)})));
        }
        actions.push(view.action("Open in Browser", "open", website(league, &season, day, game)));
        for side in ["home", "away"] {
            let team = &game["teams"][side];
            let key = id(&team["dflDatalibraryClubId"]);
            if !key.is_empty() {
                actions.push(view.action(&format!("Show {}", show(&team["nameShort"])), "push", json!({"v": "club", "comp": league, "id": key})));
            }
        }
        actions.extend_from_slice(&common);
        let local = start(game).map(|t| t.with_timezone(&chrono::Local));
        let fixed = game["matchDateFixed"] != false;
        let clock = match local {
            Some(time) if fixed => time.format("%H:%M").to_string(),
            _ => "Time open".into(),
        };
        let heading = local.map(|t| shared::day(t.date_naive(), shared::today())).unwrap_or_else(|| "Date open".into());
        let station = list(&stations["broadcasts"]).iter().find(|b| b["dflDatalibraryMatchId"] == game["dflDatalibraryMatchId"]);
        let icon = if phase == Phase::Live { "🔴".into() } else { shared::picture(&game["teams"]["home"]["logoUrl"]) };
        let row = shared::row(
            &format!("match-{index}"),
            &versus(game),
            "",
            &icon,
            &[station.map(|b| show(&b["broadcasterName"])).unwrap_or_default(), label, clock],
            &actions,
        );
        match sections.last_mut().filter(|(title, _)| *title == heading) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((heading, vec![row])),
        }
    }
    let sections = sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter matches", "searchBarAccessory": dropdown, "actionIds": common}), sections);
    Ok(shared::finish_live(state, view, &title, root, live))
}

fn days(state: &mut Value, screen: &Value) -> Value {
    let shown = int(&screen["day"]).unwrap_or(0);
    let mut view = ui::View::default();
    let rows = (1..=MATCHDAYS)
        .map(|day| {
            let pick = view.action("Show Matchday", "day", json!({"day": day}));
            let here = if day == shown { "Shown now".into() } else { String::new() };
            shared::row(&format!("day-{day}"), &format!("Matchday {day}"), "", "", &[here], &[pick])
        })
        .collect();
    shared::finish(state, view, "Choose Matchday", ui::node("List", json!({"searchBarPlaceholder": "Filter matchdays"}), rows))
}

/// One entry of the live ticker as Markdown; nothing for pictures, videos and polls.
fn entry(entry: &Value, names: (&str, &str)) -> Option<String> {
    let detail = &entry["detail"];
    let side = match ui::text(entry, "side") {
        "home" => names.0,
        "away" => names.1,
        _ => "",
    };
    let by = |name: &Value| shared::joined(&[show(&name["name"]), side.to_owned()], ", ");
    let score = match (int(&detail["score"]["home"]), int(&detail["score"]["away"])) {
        (Some(h), Some(a)) => format!(" ({h}–{a})"),
        _ => String::new(),
    };
    let text = match ui::text(entry, "entryType") {
        "goal" | "ownGoal" => {
            let how = if detail["penalty"] == true { ", penalty" } else { "" };
            let assist = show(&detail["assist"]["name"]);
            let assist = if assist.is_empty() { assist } else { format!(", assist by {assist}") };
            format!("⚽ {}{how}{assist}{score}", by(&detail["scorer"]))
        }
        "yellowCard" => format!("🟨 {}", by(&detail["person"])),
        "yellowRedCard" => format!("🟨🟥 {}", by(&detail["person"])),
        "redCard" => format!("🟥 {}", by(&detail["person"])),
        "sub" => format!("🔁 {} for {}, {side}", show(&detail["in"]["name"]), show(&detail["out"]["name"])),
        "end_firstHalf" => format!("Half-time{score}"),
        "finalWhistle" => format!("Full time{score}"),
        "videoAssistant" => shared::joined(&["VAR".into(), show(&detail["headline"]), show(&detail["text"])], ": "),
        "playerOfTheMatch" => format!("Player of the match: {}", show(&detail["playerOfTheMatch"]["name"])),
        "freetext" | "stats" => {
            let text = ui::clean_line(ui::text(detail, "text"), 900);
            shared::joined(&[show(&detail["headline"]), text], ": ")
        }
        _ => return None,
    };
    if text.trim().is_empty() || entry["hidden"] == true {
        return None;
    }
    let minute = match (int(&entry["playtime"]["minute"]), int(&entry["playtime"]["injuryTime"])) {
        (Some(minute), Some(extra)) if minute > 0 && extra > 0 => format!("**{minute}+{extra}'** "),
        (Some(minute), _) if minute > 0 => format!("**{minute}'** "),
        _ => String::new(),
    };
    Some(format!("- {minute}{}", ui::escape_markdown(&text)))
}

async fn match_view(state: &mut Value, screen: &Value, tag: &str, fresh: bool) -> Result<Value, String> {
    let game = page(ui::text(screen, "url"), tag, "matchdays", age(fresh)).await?;
    let name = versus(&game);
    let (state_of, label) = phase(&game);
    let when = start(&game).map(shared::local_moment).unwrap_or_default();
    let headline = if state_of == Phase::Upcoming { format!("Kick-off: {}", first(&[when.clone(), "not known yet".into()])) } else { label.clone() };
    let mut entries: Vec<&Value> = match &game["liveBlogEntries"] {
        Value::Object(entries) => entries.values().collect(),
        Value::Array(entries) => entries.iter().collect(),
        _ => vec![],
    };
    entries.sort_by_key(|entry| std::cmp::Reverse(int(&entry["order"]).unwrap_or(0)));
    let side = |side: &str| show(&game["teams"][side]["nameShort"]);
    let (home, away) = (side("home"), side("away"));
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&headline));
    let names = |side: &str| -> Option<String> {
        let found = entries.iter().find(|entry| entry["entryType"] == "lineup" && entry["side"] == side)?;
        let players: Vec<String> = list(&found["detail"]["lineup"])
            .iter()
            .take(11)
            .map(|p| format!("{} {}", show(&p["shirtNumber"]), show(&p["name"])).trim().to_owned())
            .collect();
        (!players.is_empty()).then(|| ui::escape_markdown(&players.join(", ")))
    };
    for (side, name) in [("home", &home), ("away", &away)] {
        if let Some(players) = names(side) {
            markdown.push_str(&format!("\n**{}:** {players}\n", ui::escape_markdown(name)));
        }
    }
    let lines: Vec<String> = entries.iter().filter_map(|e| entry(e, (&home, &away))).take(150).collect();
    if !lines.is_empty() {
        markdown.push_str(&format!("\n## Ticker\n\n{}\n", lines.join("\n")));
    }
    let mut view = ui::View::default();
    let actions = [view.action("Open in Browser", "open", ui::text(screen, "web")), view.action("Refresh", "refresh", Value::Null)];
    let referee = &game["referee"];
    let rows = shared::labels(
        "Detail",
        &[
            ("Status", first(&[label, "Not started".into()])),
            ("Kick-off", when),
            ("Round", show(&game["matchdayLabel"])),
            ("Stadium", show(&game["stadiumName"])),
            ("Spectators", int(&game["environment"]["numberOfSpectators"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()),
            ("Referee", shared::joined(&[show(&referee["firstName"]), show(&referee["lastName"])], " ")),
        ],
    );
    Ok(shared::finish_live(state, view, &name, shared::detail(&markdown, &actions, rows), state_of == Phase::Live))
}

// ---- Clubs ----

async fn all_clubs(key: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let config = shared::get(SERVICE, &format!("{API}/config/configNode.json"), age(fresh).max(shared::RECENT)).await?;
    let seasons = config.as_object().into_iter().flatten().map(|(_, league)| id(&league["season"]["dflDatalibrarySeasonId"]));
    let season = seasons.into_iter().find(|season| !season.is_empty()).ok_or("The Bundesliga data service names no season")?;
    api(key, &format!("club?seasonId={season}"), age(fresh)).await
}

async fn clubs(state: &mut Value, screen: &Value, key: &str, club: &str, fresh: bool) -> Result<Value, String> {
    let (league, name) = league(screen);
    let data = all_clubs(key, fresh).await?;
    let mut view = ui::View::default();
    let dropdown = league_choice(&mut view, league);
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let (mut own, mut others) = (vec![], vec![]);
    for team in list(&data[*league]).iter().take(100) {
        let key = id(&team["id"]);
        if key.is_empty() {
            continue;
        }
        let full = show(&team["name"]["full"]);
        let actions = [
            view.action("Show Club", "push", json!({"v": "club", "comp": league, "id": key})),
            view.action("Show Squad", "push", json!({"v": "squad", "id": key, "name": full})),
            view.action("Open in Browser", "open", club_page(league, team)),
            common[0].clone(),
        ];
        let icon = shared::picture(&team["logos"][0]["uri"]);
        let row = shared::row(&key, &full, &show(&team["stadium"]["name"]), &icon, &[show(&team["threeLetterCode"])], &actions);
        if key == club { own.push(row) } else { others.push(row) }
    }
    if own.is_empty() && others.is_empty() {
        return Ok(shared::notice(state, view, "Clubs", "The data service lists no clubs right now.", &common, Some(dropdown)));
    }
    let sections = [("Your Club", own), (name, others)];
    let sections = sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": common}), sections);
    Ok(shared::finish(state, view, "Clubs", root))
}

fn club_page(league: &str, team: &Value) -> String {
    format!("{SITE}/{league}/clubs/{}", id(&team["name"]["slugifiedFull"]))
}

/// The service writes "__phone__" where it knows nothing.
fn known(value: &Value) -> String {
    let text = show(value);
    if text.starts_with("__") { String::new() } else { text }
}

async fn club_view(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let (league, _) = league(screen);
    let wanted = id(&screen["id"]);
    let data = all_clubs(key, fresh).await?;
    let groups = data.as_object().into_iter().flatten().map(|(_, clubs)| clubs);
    let team = groups.into_iter().flat_map(list).find(|team| id(&team["id"]) == wanted);
    let team = team.ok_or("The data service does not know this club")?;
    let name = show(&team["name"]["full"]);
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&known(&team["name"]["withFormOfCompany"])));
    let ground = shared::picture(&team["stadium"]["imageUrl"]);
    if !ground.is_empty() {
        markdown.push_str(&format!("\n![Stadium]({ground})\n"));
    }
    let contact = &team["contact"];
    let site = match known(&contact["homepage"]) {
        site if site.is_empty() || site.contains("://") => site,
        site => format!("https://{site}"),
    };
    let mut view = ui::View::default();
    let mut actions = vec![
        view.action("Show Squad", "push", json!({"v": "squad", "id": wanted, "name": name})),
        view.action("Open in Browser", "open", club_page(league, team)),
    ];
    if web::safe_link(&site).is_some() {
        actions.push(view.action("Open Club Website", "open", site.clone()));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let street = shared::joined(&[known(&contact["street"]), known(&contact["houseNumber"])], " ");
    let city = shared::joined(&[known(&contact["postalCode"]), known(&contact["city"])], " ");
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Founded", known(&team["founded"])),
            ("Stadium", known(&team["stadium"]["name"])),
            ("Capacity", known(&team["stadium"]["capacity"])),
            ("Address", shared::joined(&[street, city], ", ")),
            ("Phone", known(&contact["phone"])),
            ("Email", known(&contact["email"])),
        ],
    );
    for (title, target) in [
        ("Website", site),
        ("Tickets", known(&contact["tickets"])),
        ("Map", known(&team["stadium"]["mapsUrl"])),
        ("X", known(&contact["twitter"])),
        ("Facebook", known(&contact["facebook"])),
        ("Instagram", known(&contact["instagram"])),
    ] {
        rows.extend(shared::link("Detail", title, "Open", &target));
    }
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

const POSITIONS: [(&str, &str); 4] =
    [("GOALKEEPER", "Goalkeepers"), ("DEFENSE", "Defenders"), ("MIDFIELD", "Midfielders"), ("ATTACK", "Forwards")];

async fn squad(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let (club, name) = (id(&screen["id"]), show(&screen["name"]));
    let data = api(key, &format!("person/personsbyclub/{club}"), age(fresh)).await?;
    let mut view = ui::View::default();
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let row = |view: &mut ui::View, person: &Value, player: bool| {
        let slug = id(&person["name"]["slugifiedFull"]);
        let mut actions = vec![];
        if player && !slug.is_empty() {
            actions.push(view.action("Show Player", "push", json!({"v": "player", "slug": slug})));
            actions.push(view.action("Open in Browser", "open", format!("{SITE}/bundesliga/player/{slug}")));
        }
        actions.extend_from_slice(&common);
        let photo = first(&[
            shared::picture(&person["playerImages"]["FACE_CIRCLE"]),
            shared::picture(&person["personImages"]["FACE_CIRCLE"]),
        ]);
        let title = first(&[show(&person["name"]["alias"]), show(&person["name"]["full"])]);
        let origin = &person["nationality"];
        let origin = shared::joined(&[show(&origin["firstNationality"]), show(&origin["secondNationality"])], ", ");
        shared::row(&format!("p-{}", id(&person["id"])), &title, &origin, &photo, &[show(&person["shirtNumber"])], &actions)
    };
    let mut sections = vec![];
    for (group, title) in POSITIONS {
        let rows: Vec<Value> = list(&data["players"][group]).iter().take(60).map(|p| row(&mut view, p, true)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    let staff = [("DL_HEAD_COACH", "Head coach"), ("DL_ASSISTANT_HEAD_COACH", "Assistant coaches")];
    for (group, title) in staff {
        let rows: Vec<Value> = list(&data["roles"][group]).iter().take(20).map(|p| row(&mut view, p, false)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    let title = format!("Squad of {name}");
    if sections.is_empty() {
        return Ok(shared::notice(state, view, &title, "The data service lists no players for this club.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter players", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root))
}

async fn player(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let slug = id(&screen["slug"]);
    let person = api(key, &format!("person/personbyslug/{slug}"), age(fresh)).await?;
    let name = first(&[show(&person["names"]["alias"]), show(&person["names"]["full"])]);
    if name.is_empty() {
        return Err("The data service does not know this player".into());
    }
    let mut markdown = format!("# {}\n", ui::escape_markdown(&name));
    let photo = first(&[shared::picture(&person["playerImages"]["HALF_BODY"]), shared::picture(&person["playerImages"]["PORTRAIT_M"])]);
    if !photo.is_empty() {
        markdown.push_str(&format!("\n![Portrait]({photo})\n"));
    }
    let mut view = ui::View::default();
    let actions = [
        view.action("Open in Browser", "open", format!("{SITE}/bundesliga/player/{slug}")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let position = POSITIONS.iter().find(|(key, _)| person["position"] == *key).map(|(_, title)| title.trim_end_matches('s').to_owned());
    let (bio, birth, origin) = (&person["bio"], &person["birth"], &person["nationality"]);
    let unit = |value: &Value, unit: &str| int(value).filter(|n| *n > 0).map(|n| format!("{n} {unit}")).unwrap_or_default();
    let born = ui::text(birth, "date").parse::<chrono::NaiveDate>().map(|d| d.format("%-d %b %Y").to_string()).unwrap_or_default();
    let rows = shared::labels(
        "Detail",
        &[
            ("Full name", show(&person["names"]["full"])),
            ("Position", position.unwrap_or_default()),
            ("Shirt number", show(&person["shirtNumber"])),
            ("Nationality", shared::joined(&[show(&origin["firstNationality"]), show(&origin["secondNationality"])], ", ")),
            ("Born", born),
            ("Place of birth", shared::joined(&[show(&birth["place"]), show(&birth["country"])], ", ")),
            ("Height", unit(&bio["height"]["height"], "cm")),
            ("Weight", unit(&bio["weight"]["weight"], "kg")),
        ],
    );
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

// ---- Command ----

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let league = shared::remembered(ctx, "league").await;
    let root = match command {
        "table" => json!({"v": "table", "comp": league}),
        "result" => json!({"v": "results", "comp": league, "day": 0}),
        "club" => json!({"v": "clubs", "comp": league}),
        _ => return Err("Unknown command".into()),
    };
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(verb, data) => {
            if verb == "day" {
                shared::pop(state);
                shared::change_top(state, &data);
            }
            (false, false)
        }
    };
    let preferences = &payload["preferences"];
    let (key, tag, club) = (ui::text(preferences, "apikey"), ui::text(preferences, "appstateid"), ui::text(preferences, "club"));
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "results" => results(state, &screen, (tag, key), fresh).await,
        "days" => Ok(days(state, &screen)),
        "match" => match_view(state, &screen, tag, fresh).await,
        "clubs" => clubs(state, &screen, key, club, fresh).await,
        "club" => club_view(state, &screen, key, fresh).await,
        "squad" => squad(state, &screen, key, fresh).await,
        "player" => player(state, &screen, key, fresh).await,
        _ => table(state, &screen, tag, club, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| {
        if reason == NO_KEY && !auto {
            return shared::setup(state, "API key not accepted", NO_KEY);
        }
        shared::failed(state, auto, "Could not load the Bundesliga", &reason, SITE)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_matching_entry_of_the_page_counts() {
        let page = |state: &str| format!("<script id=\"ng-state\" type=\"application/json\">{state}</script>").into_bytes();
        let plain = page(r#"{"a/liveTable": 1, "b/liveTable": {"entries": []}, "z": 3}"#);
        assert_eq!(state_entry(&plain, "ng-state", "liveTable").unwrap(), json!({"entries": []}));
        assert_eq!(state_entry(&page("{&q;liveTable&q;: &q;it&s;s&q;}"), "ng-state", "liveTable").unwrap(), "it's");
        for broken in [page("{"), page("[]"), page("{}"), b"<html>".to_vec(), vec![0xff]] {
            assert!(state_entry(&broken, "ng-state", "liveTable").is_err());
        }
        assert!(state_entry(&plain, "other", "liveTable").unwrap_err().contains("Application State ID"));
    }

    #[test]
    fn every_match_state_has_words() {
        for (status, minute, expected, label) in [
            ("PRE_MATCH", json!(null), Phase::Upcoming, ""),
            ("FIRST_HALF", json!({"minute": 45, "injuryTime": 2}), Phase::Live, "Live 45+2'"),
            ("SECOND_HALF", json!({"minute": 67, "injuryTime": 0}), Phase::Live, "Live 67'"),
            ("HALF", json!({"minute": 45}), Phase::Live, "Half-time"),
            ("FINAL_WHISTLE", json!({"minute": 90}), Phase::Finished, "Full time"),
            ("POSTPONED", json!(null), Phase::Off, "Postponed"),
        ] {
            assert_eq!(phase(&json!({"matchStatus": status, "minuteOfPlay": minute})), (expected, label.to_owned()), "{status}");
        }
        assert_eq!(phase(&Value::Null).0, Phase::Upcoming);
    }

    #[test]
    fn the_season_follows_the_matches() {
        assert_eq!(season_of(&[json!({}), json!({"plannedKickOff": "2026-11-20T19:30:00+0000"})]), "2026-2027");
        assert_eq!(season_of(&[json!({"plannedKickOff": "2027-05-20T13:30:00+0000"})]), "2026-2027");
        assert_eq!(season_of(&[]).len(), 9);
    }

    #[test]
    fn ticker_entries_become_lines() {
        let line = |value: Value| entry(&value, ("Bayern", "Köln"));
        assert_eq!(
            line(json!({"entryType": "goal", "side": "away", "playtime": {"minute": 12, "injuryTime": 0},
                "detail": {"scorer": {"name": "M_oore"}, "assist": {"name": "El Mala"}, "score": {"home": 0, "away": 1}}})).as_deref(),
            Some("- **12'** ⚽ M\\_oore, Köln, assist by El Mala \\(0–1\\)")
        );
        assert_eq!(
            line(json!({"entryType": "sub", "side": "home", "playtime": {"minute": 45, "injuryTime": 3},
                "detail": {"in": {"name": "A"}, "out": {"name": "B"}}})).as_deref(),
            Some("- **45+3'** 🔁 A for B, Bayern")
        );
        assert_eq!(line(json!({"entryType": "freetext", "detail": {"headline": "Привет ⚽"}})).as_deref(), Some("- Привет ⚽"));
        for silent in [json!({"entryType": "image"}), json!({"entryType": "freetext", "detail": {}}), json!(null)] {
            assert_eq!(line(silent), None);
        }
    }

    #[test]
    fn placeholders_are_not_facts() {
        assert_eq!(known(&json!("__phone__")), "");
        assert_eq!(known(&json!("0221")), "0221");
        assert_eq!(ticker(&json!({"dflDatalibraryMatchId": "x"})), None);
    }
}
