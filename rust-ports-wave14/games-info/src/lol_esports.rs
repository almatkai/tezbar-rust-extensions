//! LoL Esports: match schedule and standings per league.
use crate::shared::{self, Step};
use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://esports-api.lolesports.com/persisted/gw";
const SITE: &str = "https://lolesports.com";
/// The key of the lolesports.com website itself. It is public and the same for everyone.
const WEBSITE_KEY: &str = "0TvQnueqKa5mxJntVWt0w4LpLfEkrV1Ta8rQBb9Z";
/// The league the original starts with (LEC).
const FIRST_LEAGUE: &str = "98767991302996019";

async fn api(path: &str, query: &[(&str, &str)], fresh: bool) -> Result<Arc<Value>, String> {
    let mut all = vec![("hl", "en-US")];
    all.extend(query);
    let url = shared::address(&format!("{API}/{path}"), &all);
    let load = async {
        let request = web::Request::get(&url).header("x-api-key", WEBSITE_KEY);
        let mut data = shared::send("LoL Esports", request).await?.json()?;
        match data["data"].take() {
            Value::Object(data) => Ok(Value::Object(data)),
            _ => Err("LoL Esports sent an answer this extension does not understand".into()),
        }
    };
    shared::cached(&url, shared::age(fresh), load).await
}

/// The league menu. Without the list of leagues the rest of the screen still works.
fn leagues(view: &mut ui::View, data: &Result<Arc<Value>, String>, selected: &str) -> Value {
    let mut options: Vec<(String, String)> = data
        .iter()
        .flat_map(|data| shared::list(&data["leagues"]))
        .map(|league| (shared::id(&league["id"]), shared::show(&league["name"])))
        .filter(|(id, name)| !id.is_empty() && !name.is_empty())
        .take(200)
        .collect();
    if !options.iter().any(|(id, _)| id == selected) {
        options.insert(0, (selected.to_owned(), "Current league".into()));
    }
    shared::choice(view, "Select league", selected, "league", Some("league"), &options)
}

// ---- Schedule ----

fn team(event: &Value, index: usize) -> (String, Option<i64>) {
    let team = &event["match"]["teams"][index];
    let decided = team["result"]["outcome"].is_string();
    let wins = shared::int(&team["result"]["gameWins"]);
    (shared::first(&[shared::show(&team["name"]), "TBD".into()]), wins.filter(|_| decided))
}

fn versus(event: &Value) -> String {
    match (team(event, 0), team(event, 1)) {
        ((a, Some(x)), (b, Some(y))) => format!("{a} {x} - {y} {b}"),
        ((a, _), (b, _)) => format!("{a} - {b}"),
    }
}

struct Match<'a> {
    event: &'a Value,
    start: DateTime<Utc>,
    id: String,
}

fn matches_of(schedule: &Value) -> Vec<Match<'_>> {
    let mut all: Vec<Match> = shared::list(&schedule["schedule"]["events"])
        .iter()
        .filter(|event| event["type"] == "match")
        .filter_map(|event| {
            let start = shared::utc(ui::text(event, "startTime"))?;
            Some(Match { event, start, id: shared::id(&event["match"]["id"]) }).filter(|found| !found.id.is_empty())
        })
        .collect();
    all.sort_by_key(|found| found.start);
    all
}

/// Days with something still to play come first, soonest first. Then the results, latest first.
fn days<'a>(matches: &'a [Match<'a>]) -> Vec<(NaiveDate, Vec<&'a Match<'a>>)> {
    let mut days: BTreeMap<NaiveDate, Vec<&Match>> = BTreeMap::new();
    for found in matches {
        days.entry(found.start.with_timezone(&Local).date_naive()).or_default().push(found);
    }
    let (open, over): (Vec<_>, Vec<_>) =
        days.into_iter().partition(|(_, matches)| matches.iter().any(|found| found.event["state"] != "completed"));
    open.into_iter().chain(over.into_iter().rev()).collect()
}

async fn schedule(state: &mut Value, league: &str, fresh: bool) -> Result<Value, String> {
    let query = [("leagueId", league)];
    let (menu, data) = tokio::join!(api("getLeagues", &[], fresh), api("getSchedule", &query, fresh));
    let data = data?;
    let mut view = ui::View::default();
    let dropdown = leagues(&mut view, &menu, league);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let website = view.action("Open lolesports.com", "open", SITE);
    let matches = matches_of(&data);
    let sections: Vec<Value> = days(&matches)
        .into_iter()
        .map(|(date, matches)| {
            let heading = shared::day(date, shared::today());
            let rows = matches.into_iter().map(|found| match_row(&mut view, found, &heading, &[website.clone(), refresh.clone()])).collect();
            ui::section(&heading, rows)
        })
        .collect();
    if sections.is_empty() {
        let text = "This league has no matches on the schedule.";
        return Ok(shared::notice(state, view, "No matches", text, &[refresh, website], Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search teams and days", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        sections,
    );
    Ok(shared::finish(state, view, "LoL Esports Schedule", root))
}

fn match_row(view: &mut ui::View, found: &Match, heading: &str, common: &[String]) -> Value {
    let event = found.event;
    let games = shared::int(&event["match"]["strategy"]["count"]).unwrap_or(1).clamp(1, 9);
    let (icon, status) = match ui::text(event, "state") {
        "completed" => ("CheckCircle", "Finished"),
        "inProgress" => ("Livestream", "Live"),
        _ => ("Calendar", ""),
    };
    let ((home, _), (away, _)) = (team(event, 0), team(event, 1));
    let mut actions = vec![];
    if status != "Finished" {
        let data = json!({"id": found.id, "title": format!("{home} vs {away}"), "start": found.start.timestamp(), "games": games});
        actions.push(view.action("Add to Calendar", "calendar", data));
    }
    actions.extend_from_slice(common);
    let row = shared::row(
        &found.id,
        &found.start.with_timezone(&Local).format("%H:%M").to_string(),
        &versus(event),
        icon,
        &[status.into(), shared::show(&event["blockName"]), format!("BO{games}")],
        &actions,
    );
    let codes = [0, 1].map(|index| shared::show(&event["match"]["teams"][index]["code"]));
    shared::keywords(row, &[heading.to_owned(), codes[0].clone(), codes[1].clone()])
}

// ---- Calendar ----

fn calendar_text(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\n', "\\n").replace('\r', "")
}

/// Lines longer than 75 bytes continue on the next one after a space.
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut length = 0;
    for c in line.chars() {
        if length + c.len_utf8() > 73 {
            out.push_str("\r\n ");
            length = 0;
        }
        length += c.len_utf8();
        out.push(c);
    }
    out + "\r\n"
}

/// One event. A best of five usually takes three hours, a best of three two.
fn calendar_file(data: &Value, now: DateTime<Utc>) -> Option<String> {
    let start = DateTime::from_timestamp(data["start"].as_i64()?, 0)?;
    let games = shared::int(&data["games"]).unwrap_or(1).clamp(1, 9);
    let end = start + Duration::hours(games / 2 + 1);
    let stamp = |time: DateTime<Utc>| time.format("%Y%m%dT%H%M%SZ").to_string();
    let lines = [
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".into(),
        "PRODID:-//Tezbar//LoL Esports//EN".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:lol-{}@tezbar", ui::text(data, "id")),
        format!("DTSTAMP:{}", stamp(now)),
        format!("DTSTART:{}", stamp(start)),
        format!("DTEND:{}", stamp(end)),
        format!("SUMMARY:{}", calendar_text(ui::text(data, "title"))),
        "END:VEVENT".into(),
        "END:VCALENDAR".into(),
    ];
    Some(lines.iter().map(|line| fold(line)).collect())
}

/// Hands the event to the calendar app, which asks before it adds anything.
async fn add_to_calendar(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    let text = calendar_file(data, Utc::now()).ok_or("The time of this match is not known")?;
    let folder = ctx.paths.temp_dir.clone();
    let path = folder.join(format!("lol-{}.ics", shared::id(&data["id"])));
    let target = path.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, text)))
        .await
        .map_err(|_| "Writing the calendar file failed unexpectedly")?
        .map_err(|_| "Could not write the calendar file")?;
    let opened = sdk::open(ctx, &target).await.and_then(|reply| ui::checked(reply, "not opened"));
    opened.map_err(|_| "No calendar app opened the event. Set a default app for .ics files.")?;
    Ok(ui::hud("Sent to your calendar app"))
}

// ---- Standings ----

fn date(raw: &Value) -> Option<NaiveDate> {
    raw.as_str()?.get(..10)?.parse().ok()
}

/// The tournament that is being played, or else the last one that was.
fn current(tournaments: &[Value], today: NaiveDate) -> Option<(String, bool)> {
    let known: Vec<_> = tournaments
        .iter()
        .filter_map(|t| Some((date(&t["startDate"])?, date(&t["endDate"])?, shared::id(&t["id"]))))
        .filter(|(start, _, id)| *start <= today && !id.is_empty())
        .collect();
    let running = known.iter().filter(|(_, end, _)| *end >= today).max_by_key(|(start, ..)| *start);
    let found = running.or_else(|| known.iter().max_by_key(|(_, end, _)| *end))?;
    Some((found.2.clone(), running.is_some()))
}

fn ranking_sections(view: &mut ui::View, standings: &Value, refresh: &str) -> Vec<Value> {
    let mut sections = vec![];
    let stages = shared::list(&standings["standings"]).iter().flat_map(|s| shared::list(&s["stages"]));
    for (index, (stage, part)) in stages.flat_map(|s| shared::list(&s["sections"]).iter().map(move |part| (s, part))).take(30).enumerate() {
        let mut rows = vec![];
        for ranking in shared::list(&part["rankings"]).iter().take(60) {
            for team in shared::list(&ranking["teams"]).iter().take(60) {
                let name = shared::first(&[shared::show(&team["name"]), "TBD".into()]);
                let record = match (shared::int(&team["record"]["wins"]), shared::int(&team["record"]["losses"])) {
                    (Some(wins), Some(losses)) => format!("{wins}W - {losses}L"),
                    _ => String::new(),
                };
                let copy = view.action("Copy Team Name", "copy", name.as_str());
                let row = shared::row(
                    &format!("{index}-{}", rows.len()),
                    &shared::show(&ranking["ordinal"]),
                    &name,
                    &shared::picture(&team["image"]),
                    &[record],
                    &[copy, refresh.to_owned()],
                );
                rows.push(shared::keywords(row, &[shared::show(&team["code"])]));
            }
        }
        if !rows.is_empty() {
            let (stage, part) = (shared::show(&stage["name"]), shared::show(&part["name"]));
            let heading = if part.is_empty() || part == stage { stage } else { format!("{stage}, {part}") };
            sections.push(ui::section(&heading, rows));
        }
    }
    sections
}

async fn standings(state: &mut Value, league: &str, fresh: bool) -> Result<Value, String> {
    let query = [("leagueId", league)];
    let (menu, data) = tokio::join!(api("getLeagues", &[], fresh), api("getTournamentsForLeague", &query, fresh));
    let data = data?;
    let mut view = ui::View::default();
    let dropdown = leagues(&mut view, &menu, league);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let tournament = current(shared::list(&data["leagues"][0]["tournaments"]), shared::today());
    let mut sections = vec![];
    if let Some((id, _)) = &tournament {
        let data = api("getStandingsV3", &[("tournamentId", id)], fresh).await?;
        sections = ranking_sections(&mut view, &data, &refresh);
    }
    if sections.is_empty() {
        let text = "This league has no standings yet. Tournaments without groups may never have them.";
        return Ok(shared::notice(state, view, "No standings", text, &[refresh], Some(dropdown)));
    }
    let running = tournament.is_some_and(|(_, running)| running);
    let title = if running { "LoL Esports Standings" } else { "LoL Esports Standings (last tournament)" };
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search teams and positions", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        sections,
    );
    Ok(shared::finish(state, view, title, root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"v": command, "league": FIRST_LEAGUE});
    if op == "extension:run-command" {
        let league = shared::id(&json!(shared::remembered(ctx, "league").await));
        root["league"] = json!(shared::first(&[league, FIRST_LEAGUE.into()]));
    }
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(data) => return add_to_calendar(ctx, &data).await,
    };
    let league = shared::first(&[shared::id(&shared::top(state)["league"]), FIRST_LEAGUE.into()]);
    let shown = match command {
        "show-standings" => standings(state, &league, fresh).await,
        _ => schedule(state, &league, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load LoL Esports", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upcoming_days_come_before_results() {
        let event = |time: &str, state: &str| json!({"type": "match", "startTime": time, "state": state, "match": {"id": time.get(..10)}});
        let data = json!({"schedule": {"events": [
            event("2026-01-01T12:00:00Z", "completed"), event("2026-01-05T12:00:00Z", "completed"),
            event("2026-02-01T12:00:00Z", "unstarted"), event("2026-01-20T12:00:00Z", "inProgress"),
            {"type": "show", "startTime": "2026-01-02T12:00:00Z"}, {"type": "match", "startTime": "soon", "match": {"id": "1"}},
        ]}});
        let matches = matches_of(&data);
        let order: Vec<&str> = days(&matches).iter().flat_map(|(_, day)| day.iter().map(|m| m.id.as_str())).collect();
        assert_eq!(order, ["2026-01-20", "2026-02-01", "2026-01-05", "2026-01-01"]);
    }

    #[test]
    fn scores_appear_only_after_the_match() {
        let side = |name: Value, outcome: Value| json!({"name": name, "result": {"outcome": outcome, "gameWins": 2}});
        let done = json!({"match": {"teams": [side(json!("G2"), json!("win")), side(json!("FNC"), json!("loss"))]}});
        assert_eq!(versus(&done), "G2 2 - 2 FNC");
        let open = json!({"match": {"teams": [side(json!("G2"), Value::Null)]}});
        assert_eq!(versus(&open), "G2 - TBD");
    }

    #[test]
    fn a_calendar_file_is_valid() {
        let title = format!("Ж; A, B\\C vs {}", "🎮".repeat(60));
        let data = json!({"id": "1", "title": title, "start": 1_767_225_600, "games": 5});
        let file = calendar_file(&data, DateTime::from_timestamp(0, 0).unwrap()).unwrap();
        assert!(file.contains("DTSTART:20260101T000000Z\r\n") && file.contains("DTEND:20260101T030000Z\r\n"), "{file}");
        assert!(file.split("\r\n").all(|line| line.len() <= 75), "{file}");
        assert!(file.replace("\r\n ", "").contains(&format!("SUMMARY:Ж\\; A\\, B\\\\C vs {}", "🎮".repeat(60))), "{file}");
        assert_eq!(calendar_file(&json!({}), Utc::now()), None);
    }

    #[test]
    fn the_running_tournament_wins_over_older_ones() {
        let t = |id: &str, start: &str, end: &str| json!({"id": id, "startDate": start, "endDate": end});
        let all = [t("1", "2026-01-01", "2026-02-01"), t("2", "2026-03-01", "2026-04-01"), t("3", "2026-09-01", "2026-10-01"), json!({"id": "4"})];
        let on = |day: &str| current(&all, day.parse().unwrap());
        assert_eq!(on("2026-01-10"), Some(("1".into(), true)));
        assert_eq!(on("2026-05-01"), Some(("2".into(), false)));
        assert_eq!(on("2025-05-01"), None);
    }
}
